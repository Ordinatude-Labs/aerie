# Aerie: Remote Execution and Multi-Machine Coordination

Status: draft. Design source of record. Update at every phase gate.


## 1. Problem

Several agent products now combine a desktop or web chat client with a local execution daemon. The daemon connects outbound to a gateway. A remote model can then run commands on the machine. The client shows multiple machines, terminals, jobs, approvals, and artifacts.

We will build an independent implementation with stronger safety and provider choice. The new system will use a configurable OpenAI-compatible model provider for planning and coordination. The owner enters any provider base URL and API key during setup. NeuralWatt is one preset, not the default. The hub will also expose its own OpenAI-compatible API. It will manage a fleet of Linux, Windows, FreeBSD, and macOS machines.

The app name is **Aerie**. The project lives in `/home/rmarrs/code/aerie`.

### Deployment model

Version 1 is a **single-owner installation**.

- One person installs Aerie and owns every machine, conversation, credential, and policy in it.
- The install is isolated to that owner. There are no invites, no shared tenants, no teams, and no cross-user visibility.
- Multiple machines are the point. Multiple humans are not.
- One owner account exists. It is created during setup. It has a strong password and optional TOTP or WebAuthn.
- The owner may run several bots in a squad. Bots are not people and never have independent human rights.
- API keys belong to the owner. They are for the owner's own tools, not for other people.
- Teams, organizations, workspaces, shared conversations, and human escalation to a teammate are **Version 2**. A later conversation will cover GitHub teams, Tailscale groups, and tenancy.

The plan keeps a small seam for that future: objects carry a `workspace_id`, but v1 creates exactly one workspace and one owner.

## 2. Goals

- Enroll machines with a one-time token.
- Keep every machine behind NAT. Agents connect outbound to the hub.
- Guide the user through Tailscale setup in the installer. Use secure defaults and verify the result.
- Refuse unsafe network binds. Allow loopback only, or TLS through Tailscale Serve or a user certificate.
- Chat with a tool-calling planner that runs work on one or many machines.
- Support different working styles. The default is one bot with tools. Squads of role bots are optional and start from a template.
- Let the owner choose a usage profile at setup: solo, small team, release squad, or custom.
- Work in any domain. Domain packs supply templates for software, IT operations, electrical engineering, security operations, support, and research. The core makes no assumption about code or ticketing.
- Extend the system with signed plugins and MCP servers that declare their permissions.
- Ask the human for a secret when a job needs one. The value never reaches the model or the agent logic.
- Configure any OpenAI-compatible provider during setup: OpenAI, NeuralWatt, OpenRouter, Ollama, or a custom base URL.
- Expose an OpenAI-compatible API from the hub so external tools can use the fleet as a model provider.
- Stream command output and interactive terminals to the browser and desktop app.
- Read, write, and patch files with diff review.
- Coordinate parallel jobs across machines and wait for results.
- Delegate scoped tasks to per-machine worker agents.
- Apply a per-machine and global execution policy. In v1 there is one owner, so the user scope is the owner scope.
- Ask for approval before writes and destructive commands by default.
- Require explicit, per-action human approval for every destructive action. No global mode, API key, model, or agent can bypass it.
- Prove work, not only actions. The first release ships a quality gate that verifies a checkable result against owner-signed criteria and hash-verified evidence, and no bot can mark its own work as correct. The gate is enabled per project, but the capability is not deferred.
- Learn from mistakes. Recurring causes become tested, deterministic guardrails, and a surprise enters a lane that produces a named failure type and a new detector.
- Prevent data exfiltration and spyware. Default-deny egress, protected credential paths, no hidden capabilities, no persistence without approval, and job process cleanup.
- Capture screenshots by default so the planner can verify UI work and test results, with local sensitive-content detection and user control over flagged images.
- Prefer the least expensive model that can do the task, when the user enables cost-aware routing.
- Flag free, discounted, and local models in configuration and prefer them for background work.
- Support multiple provider instances and multiple API keys with quotas, health, and per-key cost.
- Let users tune sandbox rules with toggles, with a mandatory floor they cannot quietly disable.
- Create `authorized_keys` and shell profile entries when the user explicitly asks, with a reviewable diff and a reversible change.
- Provide a hardened execution mode with an unprivileged service user, filesystem roots, sandbox profiles, and network isolation.
- Verify every software install before it runs: source allowlist, signing key and signature, hash, malware scan, static inspection, SBOM, and approval.
- Keep an inventory of installed software, hashes, signatures, and scan results.
- Record an append-only audit log.
- Persist conversations, jobs, terminals, approvals, and artifacts.
- Host MCP servers on the hub and expose their tools to the planner.
- Ship a Tauri desktop app for Linux, Windows, and macOS. FreeBSD uses the web UI.

## 3. Non-goals for v1

- Computer-use control of the remote desktop.
- A public relay service with multi-tenant billing.
- SSO/OIDC. Use one local owner account in v1. Leave a seam for OIDC.
- Multi-user support in v1. No invites, teams, organizations, shared conversations, or per-user tenancy in the first release. Version 2 adds teams (§7.45, Phase 13). The v1 data model carries the scope columns so the change is additive.
- Human escalation to a teammate in v1. Escalation goes to the owner. Version 2 adds escalation to a role holder.
- Full parity with every OpenAI endpoint. v1 implements `/v1/models` and `/v1/chat/completions`. The Responses API is a later addition.
- Tailscale Funnel. The installer and the doctor reject public exposure.
- Hidden agent capabilities. Every capability is declared, visible, and off unless stated. No silent capture, no global keylogging, no remote desktop control.
- Silent audio, video, clipboard, or input capture. These are opt-in per use, show an indicator, and are audited.
- Unannounced setting changes. An agent that needs a setting change asks the user first.
- Silent screen capture. Captures are on by default, show an indicator, and are audited. A sensitive capture is quarantined and the user decides what happens to it.
- Unrequested persistence. The agent does not create `authorized_keys`, shell profile entries, cron jobs, services, or autostart entries unless the user explicitly asks and approves the exact diff.
- A mandatory squad. Multi-bot squads are optional. A user can run the system with one bot from day one.
- A fixed process. Roles, task board, routines, and integrations are templates and optional features, not required steps.
- A hardcoded vendor or domain. Azure DevOps, GitHub, Jira, source control, and ticketing are optional adapters, never core concepts.
- A required code-development workflow. Branches, pull requests, and work items live only in the software domain pack.
- Raw secrets in the model context. The agent requests a secret from the human, and only the child process receives it.
- Unsigned plugins. Every plugin and MCP server declares permissions and is signed, scanned, and pinned.
- Data exfiltration by default. Jobs have no network unless the user approves a scoped egress policy.
- Windows GUI automation.
- Container sandbox orchestration on every machine. Document optional `bwrap` use later.
- Mobile clients.
- A bot that grades its own work. No bot sets state, signs a criterion, or removes its own gate.
- A required state machine for every task. The quality gate ships in the first release, but each project decides whether to enable it. A conversation, a routine, an email, or a reservation does not need a machine.
- A bundled Temporal, XState, or CI server. Aerie verifies evidence from the forge the owner already uses, or from a local runner.
- Software delivery as the primary scope. The generic project must pass the full acceptance suite on its own.

## 4. Verified facts

- The model layer must be provider-neutral. Every provider must expose an OpenAI-compatible `GET /models` and `POST /chat/completions`.
- NeuralWatt base URL is `https://api.neuralwatt.com/v1`. The `.ai` host does not resolve from this network. NeuralWatt is one preset.
- The API is OpenAI-compatible.
- `GET /v1/models` works with the key in `NEURALWATT_API_KEY`.
- Tool calling works. A test call to `glm-5.3-flash` returned a valid `tool_calls` response.
- Models with tools and reasoning include `glm-5.3`, `glm-5.3-flash`, `deepseek-v4-flash`, `nw-large`, `nw-flash`, `kimi-k3`, and `qwen3.6-35b`.
- `glm-5.3-flash` can return a non-standard `reasoning` field. The client must accept and display it.
- Tailscale is installed on this host. The tailnet has one online Windows host and one online Linux host. Several FreeBSD hosts are offline.
- Tailscale version is 1.104.2. MagicDNS is enabled and the tailnet suffix is a `*.ts.net` name.
- `tailscale serve --bg <port>` publishes a loopback service over HTTPS on the tailnet. `tailscale serve status --json` reports the current mapping.
- `tailscale up --auth-key=file:<path>` reads the auth key from a file. This avoids a key in the process list.
- `tailscale status --json` reports `BackendState`, `DNSName`, `MagicDNSSuffix`, and `CertDomains`.
- Rust 1.96 and Cargo 1.96 are installed. The `x86_64-unknown-freebsd` target is installed.
- `cargo-audit` is installed. ClamAV, YARA, Syft, Grype, OSV-Scanner, cosign, minisign, and `cargo-deny` are not installed on this host. Phase 2 installs or documents them through verified package sources.
- Node 24.22.1 (LTS, installed through nvm and set as the default alias), npm 11.19.1, and pnpm 12.15.0 are installed. The UI toolchain was upgraded to match: Vite 8, Vitest 5, ESLint 10, Vuetify 4, and TypeScript 6. TypeScript 7 is available but `typescript-eslint` refuses it, so lint would not run. Tauri CLI is not installed.

### 4.1 Toolchain baseline

| Tool | Version | Why |
|---|---|---|
| Rust | 1.96 on the host, 1.99 in CI and the container | The newer compiler catches lints the older one does not, so the container is the reference. See 7.49. |
| Node | 24 or later | Pinned in `.nvmrc` and `ui/.nvmrc`. The UI toolchain (Vite 8, Vitest 5, ESLint 10) requires it. |
| pnpm | 12 | Declared in `ui/package.json` as `packageManager`. |
| TypeScript | 6.0 | TypeScript 7 is newer, but `typescript-eslint` does not support it yet, so lint would not run. Revisit when the plugin catches up. |

Design input, not verified facts:

- Two internal Ordinatude Labs documents (the agentic pipeline post and the pipeline-versus-Aerie comparison) are design input. Their claims about the pipeline are accepted as intent, not as measurements.
- The pipeline post cites four studies. Aerie does not depend on their numbers. Before Aerie quotes a figure in its own docs or UI, the study must be read and the figure checked: Zhong et al. (test gaming, 54% to 9%), Wataoka et al. (self-preference bias), Cemri et al. (multi-agent failure modes), and Wu (silent-failure taxonomy).
- The design keeps the mechanism and drops the number. For example, the quality gate keeps planted defects and hidden examples, and does not hardcode a recall target from a paper.

## 4.2 Hosted build environment

The Ordinatude-Labs Dokploy instance is at <https://dokploy-admin.ordinatude.dev/>.
It runs Docker Compose services, so it builds the packaging images and produces
artefacts, but it is not an artefact store and it is not a CI system. A release
artefact that must be traceable to a commit belongs in the signed release path in
Phase 10, not in a volume on a build host.

No credential for that host belongs in this repository.

## 4.3 Supported build targets

| Target | State | How it is built |
|---|---|---|
| Linux x86_64 | works, checked on every commit | `scripts/check.sh` |
| Linux packages | `.deb`, `.rpm`, and a tar with `install.sh` build and were inspected | `installer/linux/build.sh` in a container |
| Windows x86_64 | builds, hub installs, agent refuses jobs | `installer/windows/build.sh` in a container |
| macOS | scripts written, never run | `.github/workflows/macos.yml`, dispatched by hand |
| FreeBSD | not built yet | Phase 10 |

A target is only "works" when a build runs, not when the code is claimed to be
portable. Finding 30 is what that costs.

## 5. Architecture

```mermaid
flowchart LR
  subgraph User
    WEB[Vue 3 web UI]
    DESK[Tauri desktop app]
    EXT[External OpenAI client]
  end
  subgraph Hub[Rust hub on Tailscale host]
    API[REST and WebSocket API]
    OAI[OpenAI-compatible API]
    AUTH[Auth, API keys, policy]
    ORCH[Orchestrator]
    LLM[Provider client]
    MCP[MCP host]
    DB[(SQLite)]
    ART[(Artifact store)]
  end
  subgraph Fleet
    A1[Agent: Linux]
    A2[Agent: Windows]
    A3[Agent: FreeBSD]
    A4[Agent: macOS]
  end
  WEB --> API
  DESK --> API
  EXT --> OAI
  API --> AUTH
  OAI --> AUTH
  OAI --> ORCH
  OAI --> LLM
  API --> ORCH
  ORCH --> LLM
  ORCH --> MCP
  ORCH --> DB
  AUTH --> DB
  A1 -. outbound WSS .-> API
  A2 -. outbound WSS .-> API
  A3 -. outbound WSS .-> API
  A4 -. outbound WSS .-> API
  API --> ART
```

The hub is the control plane. Agents make outbound WebSocket connections to the hub. No agent opens an inbound port. The hub does not need a public address. In v1 the hub binds to loopback and Tailscale Serve terminates TLS on the tailnet.

## 6. Repository layout

```text
aerie/
  Cargo.toml                  # workspace
  crates/
    core/                     # identifiers, errors, canonical JSON, redaction, secrets
    store/                    # SQLite schema, migrations, audit chain, secret sealing
    protocol/                 # shared message types, versioning
    policy/                   # command classification and policy resolution
    llm/                      # provider-neutral OpenAI-compatible client
    orchestrator/             # planner loop, tools, subagents
    openai-api/               # hub-side OpenAI-compatible server
    mcp/                      # MCP host and tool namespacing
    hub/                      # axum server, auth, storage, connection manager
    agent/                    # machine daemon, PTY, file ops, local policy
    installer/                # hub and agent setup wizard, doctor, service units
    eval/                     # eval harness: prompt and policy regression cases
  apps/desktop/src-tauri/     # Tauri 2 wrapper
  ui/                         # Vue 3 + Vuetify + xterm.js
  deploy/                     # systemd, launchd, rc.d, Windows service, Docker
  docs/                       # published design and operations documentation
  devcontainer/
    tpm/                      # TSS 2.0 libraries and a software TPM for the TPM backend
  scripts/                    # dev bootstrap, cross-build, e2e, check, fuzz, PKI, tpm-dev
  .github/workflows/          # CI build and test matrix
```

Use a Cargo workspace. Share protocol and policy crates between hub and agent. Keep `main` thin in both binaries.

### Repository and documentation structure

- Organization: `Ordinatude-Labs`. Repository: `aerie`. Canonical clone path: `/home/rmarrs/code/aerie`.
- Visibility starts private. License is `Apache-2.0` unless the owner decides otherwise before the first push.
- `main` is the default and protected branch. Direct pushes are rejected after bootstrap.
- The documentation is the design source of record. Code changes that alter behavior update the matching document in the same pull request.

```text
docs/
  README.md                    # index, reading order, document status
  plan/
    implementation-plan.md     # full plan, this document
    phases.md                  # phase gates and exit criteria
  architecture/
    overview.md                # components, trust boundaries, data flow
    protocol.md                # wire protocol, versions, message types
    data-model.md              # tables, ownership, retention
    ui.md                      # layout, interaction, visual language
  security/
    threat-model.md            # assets, adversaries, mitigations
    capabilities.md            # capability classes and R0-R3
    approvals.md               # grants, single-use, expiry, binding
    supply-chain.md            # install verification, signatures, SBOM
    screenshot-and-media.md    # capture, sensitive-data handling, consent
    egress-and-sandbox.md      # egress policy, sandbox floors, backends
  components/
    hub.md
    agent.md
    providers-and-projects.md   # providers, keys, projects, fit detection
    orchestrator.md
    policy.md
    plugins-and-mcp.md
    secrets.md
    quality-gate.md             # criteria, guards, evidence, reviewers
  quality/
    acceptance-criteria.md      # criterion format, signing, hashing, gaps
    state-machines.md           # machine format, guards, budgets, journal
    evidence-bundles.md         # bundle schema, hashes, claim matching
    reviewer-independence.md    # family separation, holdouts, planted defects
    autonomy-ladder.md          # gate removal thresholds and reset rules
    unknown-failures.md         # freeze, snapshot, triage, promote
    guardrails.md               # registry, fixtures, retirement
    watch-system.md             # detectors, severities, alerts, drills
  features/
    scheduling-and-triggers.md
    agent-messaging.md
    squads.md
    signed-transfers.md
    updates.md
    desktop-containers.md
    resource-broker.md
    mobile.md
    assistant-actions.md
    memory.md
    notifications.md
    governance.md
    workspace-hygiene.md
    teams-v2.md                 # teams, roles, grants, requests, federation
  operations/
    install.md
    tailscale.md
    direct-lan.md
    doctor.md
    backup-and-restore.md
    upgrade-and-rollback.md
  decisions/
    README.md                  # ADR index
    0001-single-owner-deployment.md
    0002-outbound-websocket-transport.md
    0003-project-scoped-provider-keys.md
    0004-per-action-approval-grants.md
    0005-federated-teams-v2.md   # v2: federation over a shared hub
  appendix/
    tailscale-acl.md
    workflow-mapping.md
    backlog.md
    v2-multi-user.md
```

Rules for the documents:

- Every document starts with a status line: `Status: draft | accepted | implemented`.
- Every document links its parent in `docs/README.md` and its related ADRs.
- `docs/README.md` holds the reading order: overview, architecture, security, then components and features.
- The plan in `docs/plan/implementation-plan.md` is generated from the working plan and kept in sync at each phase gate.
- Diagrams use Mermaid so they render on the repository page.
- No document repeats a secret, a real token, a private hostname, or a personal email address. Examples use placeholders.

## 7. Component design

### 7.1 Protocol crate

- Versioned JSON envelopes over WebSocket.
- `#[serde(tag = "type", deny_unknown_fields)]` enums for requests, responses, and events.
- Request and response correlation with a UUID request ID.
- Separate event streams for job output and terminal data. Every chunk has a sequence number.
- Chunk sizes: 16 KiB to 64 KiB. Large payloads are base64 encoded only when binary.
- Protocol version handshake. The hub rejects an agent with an incompatible major version and returns a readable error.

Core message families:

- `hello`, `welcome`, `heartbeat`, `stats`.
- `job.start`, `job.started`, `job.output`, `job.exit`, `job.cancel`.
- `pty.open`, `pty.opened`, `pty.input`, `pty.output`, `pty.resize`, `pty.close`.
- `fs.read`, `fs.write`, `fs.patch`, `fs.list`, `fs.stat`, `fs.search`.
- `fs.persist.plan`, `fs.persist.apply`, `fs.persist.revert`.
- `capture.start`, `capture.frame`, `capture.stop`, `capture.list_windows`.
- `approval.request`, `approval.decision`.
- `mcp.list`, `mcp.call` for agent-local MCP servers.
- `agent.update` and `agent.restart` for operations.

### 7.2 Agent crate

- Single Rust binary. Cross-compile for Linux, Windows, FreeBSD, and macOS.
- Outbound WSS connection with exponential backoff and jitter. Reconnect forever.
- Local state directory with `agent.toml` and a secret file with mode `0600`.
- Enrollment:
  - `aerie-agent enroll --hub wss://host --token <one-time-token>`.
  - The agent receives a machine ID and a 32-byte secret. It stores a hash on the hub.
  - Rotation and revocation endpoints.
  - A token and a secret are 256 random bits, so the hub stores a single SHA-256. Argon2id is for a password, where an attacker can guess. See ADR 0009.
  - The token is spent in the same transaction that writes the machine row, with a conditional update. A race cannot spend one token twice, and a failed insert does not spend it at all.
  - A revoked machine, a quarantined machine, and a wrong secret return the same answer, so a caller cannot learn which case applies.
- Execution:
  - Non-interactive jobs use an argument vector, never a shell string, so there is no second parse.
  - The order is fixed: classify, authorise, record, run, capture, finish.
  - A refusal is an error and writes no job row. A row that says `denied` would look like a run to a later reader, and the audit chain already records the attempt.
  - The environment is cleared, then `PATH` and `HOME` are set. A job never inherits the agent secret or a provider key.
  - Non-interactive jobs use `tokio::process`. Set process group. Kill the full tree on cancel.
  - Interactive terminals use a PTY abstraction. Use `portable-pty` on Linux, Windows, and macOS. Add a small FreeBSD backend with `openpty` through `libc` if `portable-pty` does not build.
  - Capture exit code and signal. Enforce a per-job timeout.
  - Ring buffer per job, capped by bytes and time. Stream chunks to the hub. Keep a local tail for reconnects.
- File operations:
  - Read with offset and length. Return SHA-256.
  - Write with expected SHA-256 to prevent lost updates.
  - Apply unified diff. Reject a patch when the base hash does not match.
  - Canonicalize paths. Reject escapes from allowed roots. Deny sensitive paths by default.
  - Hold an exclusive lock on the target for the whole read-modify-write transaction: `flock(LOCK_EX)` on Unix, `CreateFile` with no share mode on Windows. The expected hash is checked while the lock is held, never before it. Without the lock, a check-then-write gap lets another process change the file between the check and the atomic rename. Test: a competing writer that ignores the API must not corrupt a patched file.
  - Open the final path with `O_NOFOLLOW`, and refuse when any component of the resolved path is a symbolic link that leaves an allowed root. A link swap between the resolve and the open is the same race in another form.
  - Write to a temporary file in the same directory, `fsync` it, then rename over the target. The rename is the commit point.
- Screen capture:
  - Capture the screen or one window on request. On by default, no expiry.
  - Backends: X11 and Wayland portal on Linux, Desktop Duplication or Windows.Graphics.Capture on Windows, ScreenCaptureKit on macOS, and `xwd` or the portal shim on FreeBSD.
  - Show a persistent indicator while a session is active.
  - Refuse capture when the screen is locked or the desktop is secure.
  - Strip metadata and redact configured regions.
- Persistence edits: validate, back up, write atomically, and expose a revert command for `authorized_keys` and shell profiles.
- Local policy enforcement. The agent blocks a denied action even if the hub has a bug. Fail closed.
- Heartbeat every 5 seconds with CPU, memory, disk, load, and connection state.
- Structured logs with rotation. Never log secrets or full command output at info level.
- The log goes to standard error. Standard output holds data only: an enrolment token, a machine secret, or a challenge. A caller must be able to pipe it without a log line in the stream.
- Service installation: systemd on Linux, launchd on macOS, rc.d on FreeBSD, Windows service on Windows.

### 7.3 Hub crate

- `axum` HTTP server with REST and WebSocket endpoints.
- WebSocket endpoints: `/api/agent/ws` and `/api/ui/ws`.
- REST endpoints for setup, auth, providers, API keys, machines, conversations, jobs, files, policies, approvals, MCP, audit, and settings.
- OpenAI-compatible endpoints: `/v1/models` and `/v1/chat/completions`.
- Connection manager:
  - One live socket per machine. A new socket replaces an old one and closes it with a reason.
  - Pending requests with timeouts. Cancel a request when the socket closes.
  - Backpressure per machine. Bounded channels. Disconnect a machine that cannot keep up.
- Job manager:
  - Persist a job before dispatch.
  - Store chunks in SQLite with sequence numbers.
  - Expose a cursor-based read API to the UI and the orchestrator.
  - Prune output after a retention period. Keep the summary and exit status.
- Auth:
  - One owner account with an Argon2id password hash. No user list, no roles, no invites.
  - Optional TOTP or WebAuthn for sign-in and required step-up for R3.
  - The owner can disable the account only by uninstalling or with a local recovery key.
  - Web sessions use an HttpOnly, Secure, SameSite=Strict cookie.
  - Desktop and API clients use a bearer session token.
  - Short-lived WebSocket ticket for UI sockets. Do not put the session token in the URL.
  - Login rate limit and lockout. CSRF token for state-changing REST calls.
- Storage:
  - SQLite in WAL mode with `sqlx` migrations.
  - Store artifacts on disk with SHA-256 names. Keep metadata in SQLite.
  - Encrypt secret values with AES-256-GCM under a per-class data key, wrapped by the master key. See 7.46.
  - Unlock the master key with one of six methods: a `0600` file, an environment variable, a WebAuthn passkey, the offline recovery key, a TPM 2.0 sealed blob, or the operating system credential store. A method that cannot work stops the start with a reason. See 7.46.3.
- Observability:
  - `tracing` JSON logs.
  - `/healthz` and `/readyz`.
  - Metrics counters for connections, jobs, failures, approvals, and LLM tokens.
- TLS:
  - Bind `127.0.0.1:8787` by default.
  - Support built-in rustls with a certificate and key.
  - Recommended deploy: `tailscale serve --bg 8787`. Tailscale provides TLS and tailnet access control.
  - Refuse to start on a non-loopback address without TLS. Require an explicit `allow_insecure_remote = true` flag for development, and log a loud warning.
  - Trust `Tailscale-User-*` headers only when the peer is loopback and Tailscale Serve is the configured proxy. Use these headers for optional SSO in a later phase, not for v1 login.
  - Reject requests when `tailscale funnel status` shows an active funnel mapping. The doctor checks this too.
  - Set HSTS, a strict CSP, and frame denial headers on all UI responses.

### 7.4 Model provider crate

- Thin typed client for the OpenAI-compatible API. Avoid a large SDK that hides streaming details.
- Support multiple provider instances. Each instance has its own base URL, headers, timeouts, and key pool.
- Provider instance configuration:
  - Display name and kind.
  - Base URL and optional headers.
  - Key pool: one or more API keys with labels, quotas, rate limits, and health.
  - Model list and per-model capabilities.
  - Timeout, retry, and maximum concurrency.
  - Cost tier and latency class.
  - Enabled state, scope (global, user, machine), and priority.
- Presets in the setup wizard:
  - OpenAI: `https://api.openai.com/v1`.
  - NeuralWatt: `https://api.neuralwatt.com/v1`.
  - OpenRouter: `https://openrouter.ai/api/v1`.
  - Ollama: `http://127.0.0.1:11434/v1`.
  - Custom OpenAI-compatible base URL.
- Presets only fill the form. The user can change every field.
- Local providers can have an empty API key. Support optional custom headers for Azure OpenAI and similar services.
- There is no default provider. The hub disables model features until setup finishes.
- Environment variables are an optional override for automation. They are not required.
- Store provider API keys encrypted at rest. Never send them to agents or to the browser.
- A key pool selects a key by health, quota, and rate limit. Attribution is per key. Never mix keys across users when a key belongs to one user.
- Key failures fail over to the next healthy key in the same instance. Do not fail over across unrelated accounts unless the user allows it.
- Fetch models with `GET /models`. Cache the list. Let the admin select planner, worker, and utility models.
- Allow a manual capability override when a provider does not report tool support.
- Support streaming chat completions with tool calls.
- Assemble streamed tool call fragments by index and ID.
- Accept the extra `reasoning` field and emit it as a separate stream.
- Retry 429 and 5xx responses with exponential backoff and a cap. Fail after three attempts.
- Route every model call through one hub-side request broker per provider instance. The broker paces calls with a token bucket that matches the provider's stated RPM and TPM, and it serializes the admission check. A worker never calls a provider directly.
  - Without the broker, a fan-out to several machines lets parallel workers each see spare capacity and fire at once. The provider answers with synchronized 429 responses, and the whole key pool enters quarantine together, which blocks the interactive conversation for no good reason.
  - Pacing uses the local token bucket as the authority. A 429 from the provider adjusts the bucket and quarantines one key, never the pool. Quarantine is per key and decays; it is not a global stop.
  - One slow provider must not delay another. Each instance has its own queue and its own bound.
- Enforce request timeouts. Count prompt, completion, reasoning, and cached tokens.
- Validate the provider during setup with a small, explicit test call. Let the user skip the test.

#### Pricing, free tiers, and latency classes

Every model carries pricing metadata. Routing and the UI use it.

Pricing fields per model and per provider instance:

- Input, output, and cached-input price per million tokens.
- `cost_tier`: `free`, `discounted`, `standard`, `premium`.
- `discount_percent` and `discount_ends_at`.
- `free_quota_json`: requests or tokens per day, week, or month.
- `quota_reset_at`.
- `price_source`: `provider`, `admin`, or `manual`.
- `price_confidence`: `exact`, `estimated`, or `unknown`.
- `local`: true for Ollama and other local runtimes. Local cost is zero for routing, and the host cost is shown separately.

Rules:

- A model is `free` only when the provider reports zero price or the admin marks it free.
- A `discounted` model shows the discount end date. When the date passes, the tier reverts automatically and routing recalculates.
- A model with `price_confidence=unknown` is never chosen for cost-first routing unless the user pins it.
- Track free-quota usage per key and per model. When a quota is exhausted, drop the model to its next tier and re-route.
- Show a badge in the model picker: `FREE`, `75% OFF until Nov 30`, `LOCAL`, `QUOTA LEFT 320`.
- The admin can override a price or mark a model free for a promotion. An override has an author and an expiry.
- Never assume a free promotion lasts. Re-check the provider model list on a schedule and on every conversation start.

Latency classes:

- `interactive`: the user waits. Prefer fast, capable models.
- `background`: the user can wait minutes or hours. Prefer free, discounted, local, or off-peak models.
- `batch`: the user accepts a delay and batching. Use a deferred queue.

The user and the API caller can set the latency class per request. The planner sets `background` for summarization, indexing, tagging, report generation, and non-blocking cleanups.

#### Multiple keys and multiple providers

- The owner can attach several provider instances and several keys per instance.
- A task can require a specific instance, a specific model, or a cost tier.
- The key pool implements round-robin with health checks, per-key quotas, and per-key rate limits.
- A key that returns 401, 403, or repeated 429 is quarantined for a cooldown period and reported.
- Cost and usage are recorded per key, per provider, per model, per project, and per task.
- The OpenAI-compatible API exposes the pool as model aliases. Keys stay on the hub.

#### Projects and key scoping

A project is a named context that groups work and selects which endpoint and key it may use. This keeps a work key and a personal key apart.

Examples: `Work`, `Personal`, `Client ACME`, `Lab`, `Open source`.

A project has:

- Name, color, description, and an optional icon.
- Default provider instance, default model roles, and a fallback order.
- Allowed provider instances and keys. A key can belong to one project or be shared.
- Budget per month and per day, with an alert threshold.
- Default domain pack, file roots, sandbox profile, and policy overrides within the global floor.
- A workspace subdirectory for artifacts and memory.
- Default latency class and routing mode.
- Optional environment variables for jobs, with secret references.
- An optional email/calendar account mapping for assistant actions.

Rules:

- Every conversation, job, artifact, memory entry, and cost record belongs to exactly one project.
- Routing filters the candidate models to the project's allowed instances and keys.
- A project cannot use a key that belongs to another project. The hub refuses with a clear error that names both projects.
- A shared key is usable by projects that list it explicitly.
- A project switch is explicit in the UI. A new conversation inherits the current project.
- Moving a conversation to another project is audited. It cannot move if a job is running.
- A project can be archived. Archiving keeps history and blocks new work.
- The default project is `Personal`. Setup creates it and the owner can add more.
- Budgets are enforced per project and roll up to the owner total.
- The OpenAI-compatible API key is bound to a project and inherits its provider and key mappings.
- Deleting a project requires `R3`, a typed name, and a check that no conversation or artifact is open.
- A key label shows the project and provider, never the secret. The UI warns when a work project would use a personal key, and the reverse.

#### Project classification and binding scopes

A project can be bound at several levels. The most specific binding wins.

Resolution order, highest first:

1. **Tool call override.** A specific call names a project, for example "send this from the Work mail account".
2. **Task override.** A task or subtask carries a project.
3. **Conversation.** The project selected when the conversation started.
4. **Bot or agent.** A bot has a default project, or an ordered allowlist of projects.
5. **API key.** An external API key is bound to one project.
6. **Schedule or trigger.** The binding stored with the schedule or the trigger.
7. **Machine default.** For example, the lab machine belongs to `Lab`.
8. **Owner default.** The project marked default, initially `Personal`.

Rules:

- An agent can be configured with several allowed projects. It chooses one per task from that list. It cannot choose a project outside the list.
- A tool call cannot silently change the billing account. A project change at the tool-call level must be explicit in the request, or confirmed by the user.
- A binding may be marked `locked`. A lower level cannot override a locked binding.
- A binding carries a reason, an author, a created time, and an optional expiry.
- Resolution is recorded on every model call, tool call, job, and artifact.
- A project prompt appears only when the choice is ambiguous:
  - More than one project is allowed at the resolved level.
  - No explicit binding exists.
  - The projects have different billing or data scopes.
- The prompt offers the likely choices with a reason, a "remember for this bot" option, a "remember for this task type" option, and a "remember for this machine" option.
- If only one project exists or one binding is unambiguous, the prompt is skipped.
- A prompt that would change a provider key is shown even when a binding exists, unless the binding is `locked`.
- The UI always shows the active project in the composer and on each tool card.
- A bot's allowed project list is a capability, not a hint. Removing a project takes effect on the next call and does not interrupt a running job.

#### Project fit detection and key-confirmation prompts

A project carries a billing account, a data scope, and a policy. A task can drift outside that scope. Example: a bot bound to the `Work` project is asked to book a dinner reservation. The work API key and the work data scope should not be used without a decision.

The hub cannot read intent with certainty. It uses heuristics, states them, and asks. It never switches a project or a key silently.

**Signals.** The fit check uses only local, inspectable signals:

- The domain pack and tool set of the request: personal assistant actions, reservations, personal calendar, and personal mail against a work project.
- The mail or calendar account that a task would use.
- The recipients, domains, attendees, and merchant or venue names in the request, compared with the project's known contacts and domains.
- File roots and paths, compared with the project's allowed roots.
- The conversation history topic, compared with the project's recent topics.
- The route and host of a browser action.
- The declared classification that the user set on the bot or project.
- An optional model classifier over the request text. It returns `fit`, `unclear`, or `misfit` with a one-line reason. It runs on the cheapest available model and is disabled when the request is marked private.

Signals are advisory. A weak signal never blocks a task. A strong signal always asks.

**When the check runs.** The fit check runs:

- When a conversation is created.
- When a task or subtask starts.
- Before an `R1`, `R2`, or `R3` tool call whose category differs from the project's declared categories.
- Before a cost-bearing call that would exceed the project's remaining budget but fits another allowed project.
- Before an assistant action that uses an account not mapped to the active project.

**Prompt.** The prompt names the mismatch, the active project, the key label, and the alternatives:

```text
This request looks like personal work, but the active project is Work
(NeuralWatt work key, budget 62% used).

[Continue with Work once] [Switch to Personal] [Always allow this for Work]
[Deny] [Cancel]
```

Rules:

- The options are: continue once, switch to another project from the bot's allowed list, allow this task category for this project permanently, deny this category for this project, or cancel.
- The prompt shows the reason for the mismatch. No opaque scoring.
- The prompt is shown even in `allow_all` and in unattended mode. If no user is present, the task is parked in `awaiting_decision` and is not executed with the current key.
- A locked binding cannot be switched by the prompt. The only options are continue once or cancel.
- The default button is `Cancel`, not `Continue`.
- Continuing once is recorded against the task and expires with it. It does not change the binding.
- "Always allow for this project" creates a scoped preference, not a global one. The preference records the project, the task category, the author, and an optional expiry.
- A switch selects a project from the bot's allowed projects and re-resolves the provider, key, model roles, sandbox profile, and file roots before the call continues.
- The hub never falls back to a key outside the resolved project's allowlist.
- The decision, the signals, and the final binding are written to `project_fit_decisions` and to the audit log.
- A stream of repeated prompts for the same category is collapsed into one prompt per conversation per category.
- The user can disable the fit check per project, but a misfit that would cross a billing boundary still asks once per conversation.
- The agent has a tool `propose_project_switch` that it can call when it detects the mismatch itself. The tool takes a reason, a suggested project, and a category. The hub validates the suggestion and shows the same prompt.

```mermaid
flowchart LR
  A[Task or tool call] --> B[Resolve binding]
  B --> C[Collect fit signals]
  C --> D{Fit?}
  D -- clear --> E[Run with resolved project]
  D -- unclear --> F{Strong signal?}
  F -- no --> E
  F -- yes --> G[Prompt user]
  G -- continue once --> E
  G -- always allow --> H[Store scoped preference] --> E
  G -- switch --> I[Re-resolve project] --> E
  G -- deny or cancel --> J[Stop task]
```

#### Deferred and background work

- A `deferred_tasks` queue holds light, non-urgent work: titles, summaries, embeddings for search, classification, log triage, report drafts, and bulk file annotations.
- A deferred task has a deadline class (`none`, `soon`, `by_time`), a cost ceiling, and a preferred tier.
- The scheduler runs deferred work when a free or discounted model is available, during a configured window, or when the provider is idle.
- The user sees the queue and can promote a task to interactive or cancel it.
- A deferred task never performs a write or an `R2` or `R3` action. It produces text or an artifact for review.
- Backpressure: a maximum queue depth and a maximum spend per hour.

### 7.5 Orchestrator crate

The planner is a bounded tool-calling loop.

Tools for v1:

| Tool | Purpose |
|---|---|
| `list_machines` | List machines with status, OS, arch, labels, and last seen. |
| `machine_status` | Get live metrics for one machine. |
| `run_command` | Start an asynchronous job on one machine. Returns a job ID. |
| `run_on_machines` | Fan out one command to many machines with a concurrency limit. |
| `get_job_output` | Read output from a cursor. Supports head and tail. |
| `wait_for_jobs` | Wait for all or any of a job set. Returns outcomes. |
| `cancel_job` | Cancel a job and its process tree. |
| `open_terminal` | Open a PTY on a machine. Returns a terminal ID. |
| `send_terminal_input` | Send input to a PTY. |
| `read_file` | Read a file range from a machine. |
| `write_file` | Write a file with hash protection. |
| `apply_patch` | Apply a unified diff with a base hash. |
| `list_dir` | List a directory. |
| `search_files` | Run a bounded file search. |
| `ask_user` | Ask the user a question and wait. |
| `request_approval` | Ask for explicit approval with a reason and preview. |
| `delegate_task` | Start a scoped worker agent on one machine. |
| `create_artifact` | Save a report, log, or diff as a downloadable artifact. |
| `request_secret` | Ask the human for a secret. The value goes to the child process, never to the model or the agent logic. |
| `capture_screenshot` | Capture the screen or one window on a machine. On by default. |
| `list_windows` | List visible window titles and IDs to choose a capture target. |
| `request_capture_scope` | Ask the user to confirm full-screen capture when only a window was expected. |
| `request_setting_change` | Ask the user to change a setting, with the value, scope, duration, impact, and fallback. |
| `propose_model_downgrade` | Suggest a cheaper model for a step, with the saving, the risk, and the fallback. |
| `workspace_report` | Report hub and machine storage, free space, retention, and context usage. |
| `propose_cleanup` | Propose a dry-run cleanup plan with categories, sizes, and protected items. |
| `compact_context` | Compact older context with a focus hint. Keeps decisions, paths, hashes, and open tasks. |
| `create_desktop` | Start a Linux desktop container with a purpose, resources, egress, and lifetime. |
| `request_takeover` | Ask the user to take control of the desktop container. |
| `handback_control` | Return control to the agent with an optional handoff note. |
| `destroy_desktop` | Stop and destroy the container after the user exports what is needed. |
| `find_resource` | Find machines that can reach a resource, with verification status, ACL, and access modes. |
| `device_info` | Read basic phone status after consent. |
| `device_diagnostics` | Run connectivity and storage diagnostics on the phone. |
| `device_open_setting` | Open the exact settings screen for the user. |
| `device_change_setting` | Request a setting change. The user confirms in the app and in the OS dialog. |
| `mail_draft` | Create an email draft for review. |
| `mail_send` | Send an approved email with the exact recipients, subject, body, and attachments. |
| `calendar_create` | Create or update a calendar event after review. |
| `find_availability` | Propose up to three slots that respect time zones, conflicts, and working hours. |
| `make_reservation` | Prepare a booking quote. Checkout is completed by the user. |
| `use_resource` | Use a resource through remote execution, a subtask, a signed transfer, or a scoped proxy. |
| `run_subtask` | Run a typed subtask on a cheaper model within the parent's capability and budget. |
| `capture_media` | Capture audio or video for an approved, time-limited session. |
| `read_clipboard` | Read the clipboard on request. Secrets are quarantined. |
| `write_clipboard` | Write to the clipboard on request. |
| `capture_input_events` | Observe app-scoped UI events for automation or bug reproduction. |
| `write_persistence` | Write an `authorized_keys` or shell profile entry after an explicit user request and an R3 diff approval. |
| `propose_transition` | Quality gate only. Ask the coordinator to move a task to another state. The guard decides. |
| `propose_criteria_gap` | Quality gate only. File a missing or wrong criterion for the owner to sign. |
| `submit_evidence_claim` | Quality gate only. Submit a typed claim for the hub to match against the evidence bundle. |
| `report_blocked` | Quality gate only. Report a block. Always accepted. |
| `report_confusion` | Quality gate only. Send the task to the unknown-failure lane. Always accepted. |
| `report_own_defect` | Quality gate only. Self-report a defect before review. Recorded as success. |
| `contest_finding` | Quality gate only. Contest a verifier finding with evidence. |
| `mcp__<server>__<tool>` | Namespaced MCP tools. |

Loop rules:

- Max 40 model turns per request. Max 8 parallel tool calls.
- Run independent tool calls in parallel. Serialize calls that change the same machine path or job.
- Truncate tool output in the model context. Keep full output in SQLite and artifacts.
- Summarize long output before the next model turn. Include byte counts and cursors.
- Stop on user cancellation. Cancel all child jobs and terminals.
- Persist every tool call and result.
- Show the plan and step status in the UI.

Multi-machine coordination:

- `run_on_machines` creates a job per target and returns all job IDs.
- `wait_for_jobs` supports `all` and `any` modes with a timeout.
- Worker subagents run per machine with a smaller context and only local tools. The planner sends a task, constraints, and a required output schema. The worker returns a structured report.
- A worker cannot call `delegate_task`. This prevents unbounded recursion.
- Store worker conversations with a parent link for audit and replay.

Model roles:

- The admin selects a planner, a worker, and a utility model during setup from the provider model list.
- The setup wizard shows which models report tool support.
- The planner needs tool support. Worker and utility models can be lighter or cheaper.
- The user can select a model per conversation. The hub validates the model against the provider model list or a cached list.
- If the selected provider has no tool-capable model, chat and fleet mode are disabled. Pass-through proxy mode still works.

Quality gate coordinator:

- When a project has `quality_gate = true`, the task state comes from a state machine (§7.39). The planner can only propose transitions. It cannot set state.
- The hub starts a separate check-author, implementer, and verifier run per task. Each run has its own context, its own model, and its own capability set.
- A task in `unclassified` (§7.40) accepts no new work until the owner resolves it.
- The planner still manages conversation and routine work. The gate manages only work that produces a verifiable result.

### 7.6 Policy crate

Policy modes:

- `read_only`: only classified read-only commands and read file operations.
- `ask_writes`: reads are allowed. R1 writes need approval. This is the default.
- `ask_all`: every R0 and R1 command needs approval.
- `allow_all`: all R0 and R1 operations are allowed without an approval.
- A hard deny list always applies.
- R2 destructive and R3 critical actions always need a per-action human approval. No policy mode changes this. See §7.10.

Resolution order, highest first:

1. User and machine override.
2. User default.
3. Machine default.
4. Global default.

Policy records:

- Mode.
- Ordered rules with `allow`, `ask`, or `deny` and a priority.
- Command matchers: exact binary plus argument globs.
- Path roots for file operations.
- Time window and expiry.
- Who changed the policy and when.

Command classification:

- Binaries such as `ls`, `cat`, `head`, `tail`, `grep`, `rg`, `stat`, `ps`, `df`, `free`, `uname`, `uptime`, `git status`, `git diff`, `git log`, `docker ps`, and `systemctl status` are read-only when their arguments match the allowlist.
- Shell redirection, pipes to write commands, file deletion, and process kills are R1 or R2 depending on the target.
- `sudo`, package installs, service changes, firewall changes, persistence changes, credential access, and system power are R2 or R3. They always need a per-action approval.
- Hard deny patterns: `rm -rf /`, `mkfs` on system disks, `dd` to block devices, fork bombs, writes to boot or kernel paths, and attempts to disable the agent or audit. These are non-overridable from a remote session.
- Unknown commands are treated as R2. They need approval. This is the safe default.
- Composite commands take the highest risk of any part. Inline shell code, interpreters with `-c`, and unknown binaries are R2 or R3. A script approval binds the script hash and the interpreter.
- Do not rely only on string matching. Prefer the mode plus approval when classification is uncertain.

Approval flow:

1. The hub or agent detects that an action needs approval.
2. The hub creates an approval row and sends it to the UI and the desktop app.
3. For R1, the user can allow once, allow this pattern for this machine and user, or deny.
4. For R2, the user can allow once or deny. There is no pattern allow.
5. For R3, the user completes step-up authentication, types the machine name, and allows once or denies. There is no pattern allow.
6. The hub signs a grant bound to the action hash. The agent verifies it. See §7.10.
7. The default timeout is 5 minutes for R2 and 2 minutes for R3. Timeout means deny.
8. Every decision is audited.

Self-management:

- The owner can change their own policy.
- Only an admin can change global or machine policy.
- Every change is audited. The UI shows the effective policy before the user runs work.

### 7.7 MCP crate

- Use the official Rust MCP SDK (`rmcp`) with stdio and Streamable HTTP transports.
- MCP servers run on the hub by default. This keeps credentials on the hub.
- Namespaced tools: `mcp__<server>__<tool>`.
- Enable and disable per workspace, per-server tool allowlists, and schema validation.
- Agent-local MCP servers are phase 10. The hub calls them through the agent RPC.
- MCP tool calls pass through the same policy and approval layer.

### 7.8 OpenAI-compatible server

The hub exposes a standard OpenAI-compatible API for external clients.

Endpoints:

- `GET /v1/models`
- `GET /v1/models/{model}`
- `POST /v1/chat/completions`

Authentication:

- Bearer API key with the prefix `aer_`.
- Keys are created by a user, shown once, and stored as a hash.
- A key inherits the creating user's identity and policy.
- A key can limit models, machines, and rate.
- API access is off by default. An admin enables it globally and per user.
- Session cookies are not accepted on `/v1`.

Model identifiers:

- `aerie`: the Aerie planner. The hub runs its own tool loop, executes fleet tools, and returns the final assistant message.
- `aerie/<model>`: the Aerie planner with an explicit upstream model.
- `provider/<model>`: a pass-through proxy to the configured provider. The hub forwards the request and streams the response.
- The optional header `X-Aerie-Machines` restricts a request to a comma-separated machine list. Use this header for machine targeting. Do not encode machine names in the model ID.
- The default model list includes only models that the provider reports, plus the `aerie` aliases.

Request behavior:

- Support `stream: true` and `stream: false`.
- Support `messages`, `model`, `temperature`, `top_p`, `max_tokens`, `stop`, `tools`, `tool_choice`, `response_format`, and `user`.
- In pass-through mode, forward supported fields unchanged to the provider.
- In fleet mode, the hub maps the last user message to a planner task. The response is a normal assistant message with usage.
- In fleet mode, client `tools` are rejected with `400`. The client cannot mix its own tool loop with the fleet tool loop. This rule prevents ambiguous tool results.
- Return standard OpenAI error envelopes: `{"error":{"message","type","param","code"}}`.
- Stream SSE events as `data: {chunk}` and end with `data: [DONE]`.
- Include an `X-Request-Id` header. Echo it in logs and the audit trail.
- Enforce per-key rate limits and a maximum request size.
- Record usage per key and per user.

Approval behavior:

- A fleet request can require approval. The hub sends the approval to the key owner's UI and desktop app.
- The API request waits for the decision. The default wait is 5 minutes, then the request fails with a policy error.
- A key can set `allow_all` only for R0 and R1, only if the user has `policy.self_manage`, and only if the admin allows it. The UI shows a strong warning. R2 and R3 still need a human approval.
- Audit every API request that changes a machine.

This server makes Aerie usable from Cline, Continue, Open WebUI, scripts, and any OpenAI SDK.

### 7.9 Guided installer and Tailscale onboarding

Two installers share one CLI:

- `aerie-hub install`: install, configure, and start the hub.
- `aerie-agent install`: install, enroll, and start an agent.

Shared rules:

- Interactive TUI by default. Support `--non-interactive` with explicit flags.
- Idempotent. Detect an existing install and offer repair, reconfigure, or uninstall.
- `--dry-run` prints every action and changes nothing.
- Never pass a token or key in `argv`. Read it from a prompt, stdin, or a `0600` file. Zeroize after use.
- Never pipe a remote script to a shell. Use the OS package manager. If the user chooses the vendor script, show the URL, verify a published checksum, and ask for consent.
- Verify every downloaded binary with SHA-256 and a release signature (minisign or cosign).
  The hash half is in the build: `aerie-install verify <file> --sums SHA256SUMS`
  streams the file, compares the digest, and refuses a file that the checksum
  file does not name. The signature half is also in the build, as Ed25519 over
  the exact bytes of the checksum file, checked before the hash it carries, with
  the key supplied by the operator. It is not minisign and not cosign, and it is
  not Cosign's transparency log. `aerie-install keygen` writes a key pair and
  `aerie-install sign` writes `SHA256SUMS.sig`, so a release can be signed today.
  What is missing is the release key itself, the rotation rule for it, and the
  pipeline that runs the signing, so no artefact is signed yet.
- Refuse to continue when a security check fails. Offer a clear fix and an explicit override for development only.
- Run the verification pipeline in §7.11 before installing Tailscale, an Aerie artifact, or any other package. A failed check stops the install.
- Write a log to the data directory with secrets redacted.

Implemented in Phase 2 as one binary, `aerie-install`, and not as `aerie-hub
install` plus `aerie-agent install`. It prints a plan of structured actions and
runs the same list with `--apply --yes`; the steps are the data directory, the
owner and store, the master key and recovery key, the first enrolment token, and
`tailscale serve`. It is idempotent for the store: a second run detects
`aerie.db` and issues no token. The password arrives on standard input from a
`0600` file or a pipe, never from `argv` and never from a terminal.

The walkthrough reads `/dev/tty`, not the standard input, so a pipe cannot answer
a question. It asks for the data directory, the port, Tailscale, and the owner,
shows the plan, asks for confirmation, and reads the password with the echo off.
`--non-interactive` takes every answer from a flag.

Not yet in the build: repair and uninstall, the signature and checksum
verification, the redacted log, and the service unit installation. The agent has
no installer step.

#### Hardened mode

The installer offers two agent modes:

- **Standard:** the agent runs as the invoking user. It can reach that user's files. It uses policy and approvals.
- **Hardened (recommended):** the agent runs as a dedicated unprivileged user. It has explicit file roots, no sudo, no job network by default, protected credential paths, no persistence, and an OS sandbox where available. It cannot read the user's whole home directory.

The hub defaults to hardened mode. The installer explains the trade-offs and requires an explicit choice to use standard mode.

Hardened mode controls:

- Dedicated service user with no login shell and no sudo rights.
- Writable roots: the project or work directories only.
- Read-only system paths.
- No job network unless approved.
- `no_new_privs`, rlimits, and a process group or job object.
- Linux: Landlock, seccomp, and a network namespace where available.
- Windows: restricted token and job object.
- macOS: sandbox profile.
- FreeBSD: Capsicum or a jail where available.
- No agent-local MCP in v1.
- No self-update without a signed release and admin approval.

Implemented in Phase 2: the agent has a `mode`, and `hardened` refuses to start
on a job network, a missing data directory, an empty root list, a root at `/`,
`/root`, or `/home`, and a root user. `aerie-agent doctor` reports the mode and
the refusals. The controls that need operating-system support, which are the
dedicated user, the rlimits, `no_new_privs`, Landlock, and seccomp, are not in
the build.

#### Hub installer flow

1. Preflight:
   - Detect OS, architecture, init system, and service manager.
   - Check the port, data directory, clock, disk space, and permissions.
   - Check for an existing hub installation.
2. Choose the network mode:
   - **Tailscale (recommended).** Hub is reachable only on the tailnet over HTTPS.
   - **Direct LAN with mutual TLS.** Hub listens on one private interface with TLS. Agents connect directly and verify the hub. See §7.25.
   - **Local only.** Bind `127.0.0.1`. No remote agents.
   - **Custom TLS.** User supplies a certificate and key. Bind a private address.
   - **Insecure development.** Bind a non-loopback address without TLS. Requires two explicit flags and a warning.
   - Tailscale and Direct LAN can run at the same time. A machine picks one endpoint with a preference order.
3. Tailscale onboarding (skip when the user selects Direct LAN only):
   - Detect `tailscale` and `tailscaled`. Print the exact install command for the OS if missing.
   - Linux: use the distribution package or the official repository. Do not use `curl | sh` by default.
   - Windows: `winget install Tailscale.Tailscale` or the signed MSI.
   - macOS: the Tailscale app or `brew install --cask tailscale`.
   - FreeBSD: `pkg install tailscale`, then enable and start `tailscaled`. Use `--tun=userspace-networking` when `/dev/tun` is unavailable.
   - Start and enable the service. Check `tailscale status --json` and read `BackendState`.
   - Login:
     - Interactive: run `tailscale up --hostname <aerie-hub> --advertise-tags=tag:aerie-hub`. Show the login URL. Wait for `BackendState=Running`. Offer `--qr` for headless hosts.
     - Auth key: read the key from a file and run `tailscale up --auth-key=file:<path> --hostname <aerie-hub> --advertise-tags=tag:aerie-hub`. Delete the temporary key file after use.
   - Require MagicDNS. Read `DNSName` and `MagicDNSSuffix` from `tailscale status --json`. Stop if MagicDNS is disabled.
   - Confirm the HTTPS certificate can be issued. Tailscale Serve obtains and renews the certificate. The tailnet must have HTTPS enabled in the admin console.
   - Publish the hub: `tailscale serve --bg 8787`.
   - Verify `tailscale serve status --json` shows `https://<dns-name>` to `http://127.0.0.1:8787`.
   - Verify with `GET https://<dns-name>/healthz` and a valid certificate chain.
   - Run `tailscale funnel status`. Stop if any funnel mapping is active. Funnel is not supported.
   - Record the public URL in the hub config.
4. Generate secrets:
   - Create a 32-byte master key. Write it to `master.key` with mode `0600`, or keep it in the TPM or the credential store.
   - Generate the offline recovery key, enrol it, and print it once on standard output. It is the only way back if the master key is lost. See 7.46.3.2.
   - Create a recovery kit only when the user asks. Write it with mode `0600`. Never print the key to the terminal.
   - Create the admin bootstrap token. Store only its hash. Expire it after 15 minutes.
5. Install the service:
   - System service by default, under a dedicated `aerie` user.
   - systemd hardening: `NoNewPrivileges`, `PrivateTmp`, `ProtectSystem=strict`, `ProtectHome=read-only`, and a writable data directory only.
   - launchd, rc.d, and Windows service equivalents.
6. Start and verify:
   - Start the hub. Check `/healthz` over loopback and over the Tailscale URL.
   - Open the setup URL: `https://<dns-name>/setup?token=<one-time-token>`.
   - Print the URL and the expiry. Do not write the token to logs.
7. Print the agent install command and a short security checklist:
   - Funnel is off.
   - Tailnet ACL limits port 443 to agents and users.
   - Device approval is on.
   - MFA is on for the tailnet owner.
   - Admin password is strong.
   - Master key recovery kit is stored offline.

#### Agent installer flow

1. Preflight:
   - Detect OS, architecture, init system, and existing agent.
   - Show current Tailscale state.
2. Tailscale onboarding:
   - Reuse the hub flow, with these changes:
     - `tailscale up --hostname <machine-name> --shields-up --advertise-tags=tag:aerie-agent`.
     - `--shields-up` blocks inbound connections. The agent only dials out.
     - Keep MagicDNS enabled so the agent can resolve the hub.
     - The tailnet admin must approve the new device when device approval is on.
   - Verify the agent resolves the hub DNS name and completes a TLS handshake.
3. Enrollment:
   - Prompt for the hub URL and a one-time enrollment token from the hub UI.
   - Accept the token from `--token-file` or stdin in non-interactive mode.
   - Call `POST /api/enroll` over TLS. Verify the certificate chain.
   - Show the hub certificate fingerprint and the machine name before the agent accepts the secret.
   - Store the machine ID and secret in `agent.toml` and `agent.secret` with mode `0600`.
   - Revoke the enrollment token on the hub.
4. Install the service:
   - User service by default on desktop OSes. The agent runs as the invoking user and can reach that user's files.
   - System service on servers. Create a dedicated user unless `--service-user` is explicit.
   - systemd, launchd, rc.d, and Windows service units include the same hardening as the hub.
5. Verify:
   - The hub shows the machine as online.
   - Run the doctor on the agent.
   - Print the local log path and the uninstall command.

#### Non-interactive examples

```bash
aerie-hub install \
  --mode tailscale \
  --tailscale-auth-key file:/run/aerie/ts-authkey \
  --hostname aerie-hub \
  --bind 127.0.0.1:8787 \
  --non-interactive

aerie-agent install \
  --hub wss://aerie-hub.tailnet-name.ts.net \
  --token-file /run/aerie/enroll.token \
  --mode tailscale \
  --shields-up \
  --service user \
  --non-interactive
```

#### Doctor

`aerie-hub doctor` checks:

- The bind address is loopback or TLS is configured.
- The service runs as the expected user and the data directory has safe permissions.
- The master key exists through the selected method, and a recovery envelope exists.
- A key method that cannot work reports the reason and stops the start, with no fallback.
- Tailscale is running. MagicDNS resolves. `tailscale serve` maps 443 to the hub.
- The HTTPS certificate chain is valid and the URL responds.
- Funnel is off.
- The admin account exists. The bootstrap token is expired or used.
- A provider is configured and its test call passes.
- The OpenAI API is disabled until an admin enables it.
- The audit log is writable and the hash chain verifies.
- The configured ACL can be checked only from the admin console. The doctor prints a checklist.

`aerie-agent doctor` checks:

- Tailscale is running and `--shields-up` is set.
- The hub DNS name resolves and the TLS handshake succeeds.
- The agent secret has mode `0600` and the hub accepts it.
- The service user can start a process and open a PTY.
- The configured file roots exist and are readable.
- The local policy matches the hub policy version.

Implemented in Phase 2: `aerie-hub doctor` runs 9 checks and `aerie-agent
doctor` runs 7, both with `--json` and with the exit code as the contract. The
detail and the remaining checks are in
[docs/operations/doctor.md](../operations/doctor.md).

#### Tailscale hardening

- Use tags `tag:aerie-hub` and `tag:aerie-agent`. Tagged nodes do not expire on the default key schedule.
- Require device approval for new tailnet devices.
- Enable MFA on the tailnet owner account.
- Grant only TCP 443 from agents and users to the hub. Deny everything else by default.
- Do not enable Tailscale SSH for Aerie.
- Do not use Funnel.
- Keep Tailscale auto-updates on.
- Consider tailnet lock for high-security deployments.
- Even with Tailscale, the hub requires its own login, machine secrets, and policy. Tailscale is not the only control.

Appendix A contains an ACL example.

### 7.10 Capabilities, destructive actions, and anti-rogue controls

#### The approval key on a machine

A grant is signed with Ed25519 over its body: the approval identifier, the machine, the
action hash, the approver, the nonce, and the expiry. The private half is generated once
and sealed with the master key in `hub_keys`; the public half goes to every agent in its
welcome, and the agent pins it in `<data-dir>/approval-key.json` on first contact.

That shape is the control, and not a detail of the algorithm:

- **The agent cannot sign.** It holds a public key, so the model, the agent, an API key,
  and a plugin cannot create an approval even with the whole data directory in hand. Row 97
  is what the shared-key version cost, and 7.49.72 is the change that removed it.
- **The machine is inside the signature.** A grant for one machine does not verify on
  another, even though every agent verifies with the same key.
- **A second hub cannot take the fleet.** A welcome that offers a different key is refused
  with `re-enrol the machine to trust a new hub`, so replacing the hub is an explicit act
  per machine.
- **A hub with no key sends none.** The welcome carries two empty strings, the agent pins
  nothing, and every R2 and R3 job is refused. A fake key would be worse than no key: row
  99 is the build where a welcome carried `00..00`, which parses as a small-order point.
- **Retirement keeps verification working.** `hub_keys.valid_until` stops a key from signing
  a new grant and leaves the public half in place, so a grant signed before a rotation
  still verifies until it expires.

An agent whose pinned key differs from the hub's refuses every R2 and R3 job with `the
approval was signed by key <a>, and this machine pinned <b>`, which names both values.

#### Agent capability set

The agent has no hidden features. Every capability is explicit, versioned, and visible in the UI.

| Capability | Default | Description |
|---|---|---|
| `sys.metrics` | on | CPU, memory, disk, load, uptime, agent version, integrity hash |
| `proc.exec.read` | on | Read-only commands from the approved classifier |
| `proc.exec.write` | off | Commands that change state inside allowed roots |
| `proc.pty` | off | Interactive terminal inside a sandbox profile |
| `fs.read` | on | Read files inside allowed roots |
| `fs.write` | off | Write and patch files inside allowed roots |
| `net.egress` | none | Network access for jobs: `none`, `hub`, or a scoped allowlist |
| `pkg.install` | off | Package manager install, remove, or upgrade |
| `svc.manage` | off | Start, stop, enable, or disable services |
| `sys.power` | off | Shutdown, reboot, sleep, or hibernate |
| `creds.read` | off | Read credential stores, keys, and secret files |
| `persist.change` | off | Change autostart, cron, services, registry, or shell profiles |
| `fs.persist.manage` | off | Write `authorized_keys` and shell profile entries. Requires an explicit user request and an R3 approval for the exact diff. |
| `ui.screenshot` | on | Capture the screen or one window. Sensitive captures are quarantined for a user decision. |
| `ui.audio_capture` | off | Record microphone audio during an explicit, time-limited capture |
| `ui.video_capture` | off | Record screen video or the camera during an explicit, time-limited capture |
| `ui.clipboard_read` | off | Read the clipboard on request. Secrets are detected and quarantined. |
| `ui.clipboard_write` | off | Write to the clipboard on request |
| `ui.input_events` | off | Observe app-level UI events for automation and test reproduction. Never a global keystroke logger. |
| `agent.admin` | off | Rotate the agent secret, change policy, update, or uninstall |

Each capability is granted per machine and per user. The effective set is the intersection of the user grant, the machine grant, and the global policy.

#### Security invariants

These invariants must hold at every layer. A test must exist for each one.

1. A destructive action requires a human approval that is bound to the exact action.
2. The approval is single-use, short-lived, and cannot be replayed.
3. The model, the agent, an MCP server, and an API key cannot create an approval. The agent holds a public key and no private one, so it can verify a grant and not mint one (7.49.72).
4. No policy mode, API key, or automation can disable approval for a destructive action.
5. The agent enforces policy locally. A hub bug or a forged hub message cannot bypass it.
6. A job cannot reach the network unless its network policy allows it.
7. A job cannot read a protected credential path without an explicit approval.
8. A job cannot create persistence without an explicit approval.
9. A persistence change requires an explicit user request, an R3 diff approval, a backup, and a revert path.
10. A screenshot shows a visible indicator and is audited. A capture flagged as sensitive is quarantined and is never sent to a model before the user decides.
11. A job cannot leave a process running after it exits.
12. The agent cannot update itself, change its policy, or disable audit without a signed admin action.
13. Every failure is closed. A timeout, parse error, missing key, or unknown state stops the action.
14. The full action is audited on the hub and on the agent.

#### Risk classes

| Class | Examples | Approval |
|---|---|---|
| `R0` read | `cat`, `ls`, `git status`, `ps`, `df` | Policy mode applies |
| `R1` write | Edit a project file inside an allowed root, run a formatter, start a dev server | Policy mode applies. `ask_writes` asks. |
| `R2` destructive | Delete a file outside a work root, change file modes, stop a user service, open a network listener, install a user package | Always a per-action human approval |
| `R3` critical | `sudo`, disk or partition change, system service change, boot change, firewall change, credential access, persistence (including `authorized_keys` and shell profiles), mass delete, security-control change | Always a human approval with step-up authentication and a typed confirmation. Two-person approval is optional. |

Policy modes `read_only`, `ask_writes`, `ask_all`, and `allow_all` control only `R0` and `R1`. They never control `R2` or `R3`.

Composite and interpreter commands:

- A compound command takes the highest risk of any part. Shell operators, pipes, command substitution, and redirection are parsed where possible. If parsing is uncertain, the command is `R2`.
- `bash -c`, `sh -c`, `powershell -Command`, `cmd /c`, and inline code are `R3`. The approval shows the full inline text.
- Running a script by path is `R2` by default. The approval binds the script SHA-256 and the interpreter. If the script changes after approval, the grant is invalid.
- An unknown compiled binary is `R2` until an admin adds a policy rule.
- A command that includes both read and write parts is classified by the highest-risk part.

#### Approval protocol

1. The hub or agent classifies the action and builds a canonical `ActionDescriptor`:
   - Machine ID.
   - User ID.
   - Tool name.
   - Canonical arguments.
   - Working directory.
   - Environment hash.
   - Network policy.
   - Risk class.
   - Nonce and timestamp.
2. The hub hashes the descriptor with SHA-256.
3. The UI shows the exact command or diff, the machine, the cwd, the risk class, and the network policy. Never truncate the command. Show the full text with wrapping.
4. For `R2`, the user re-enters their password. For `R3`, the user completes step-up authentication (password plus TOTP or WebAuthn) and types the machine name.
5. The hub signs an `ApprovalGrant` with its Ed25519 key:
   - Action hash.
   - Approver user ID.
   - Nonce.
   - Expiry, at most 2 minutes for `R3` and 5 minutes for `R2`.
   - Single-use flag.
6. The agent verifies the signature, expiry, nonce, and action hash. It consumes the nonce once. A mismatch stops the action.
7. The hub signs grants with an Ed25519 key that is generated at setup. The key is encrypted with the master key or stored in the OS keystore or TPM. Agents pin the public key at enrollment. A key rotation is signed by the old key and needs admin approval.
8. For high-assurance machines, R3 also requires a WebAuthn user signature over the action hash and a local approval on the machine. A compromised hub alone cannot forge this grant.
9. The hub records the request, decision, and grant in the audit log.
10. The agent re-validates the action after approval. If the command, cwd, env, or network policy changed, the grant is invalid and a new approval is required.
11. An approval for one machine or one path does not apply to another.
12. There is no "always allow" for `R2` or `R3`. The user must approve each action.
13. Approval only happens in the authenticated UI or desktop app. Do not use a one-click email or chat link. Do not approve with a GET request. Use POST with CSRF protection.
14. The user can revoke a pending approval or cancel the job from the security center.

API and model rules:

- An API request that needs `R2` or `R3` waits for the human owner to approve in the UI or desktop app.
- An API key cannot approve. A model cannot approve. An agent cannot approve.
- If the human does not answer before the timeout, the action fails closed.

Break-glass:

- Some actions are non-overridable from a remote session: writing to boot or kernel paths, disabling the agent or audit, exporting the master key, and fork bombs.
- A break-glass flow requires physical or console access to the machine, a local break-glass token, and an audit entry. Remote users and the model can never use it.
- The break-glass token is created at install, stored offline, and hashed on the machine.

#### Egress control and anti-exfiltration

- The agent control channel and job processes use separate network identities.
- Job network policy is one of:
  - `none`: loopback only. No DNS. This is the default.
  - `hub`: only the hub address and port, for tasks that need to report back.
  - `allowlist`: explicit hosts, ports, and a time limit. Requires `R2` approval.
- Enforce the policy outside the command:
  - Linux: network namespace plus nftables, or cgroup with nftables rules.
  - Windows: Windows Filtering Platform rules for the job token or AppContainer.
  - macOS: sandbox profile with network deny, or pf rules.
  - FreeBSD: pf rules, jail, or a dedicated user.
- v1 implements enforcement on Linux. Other platforms use the strongest available control and clearly report the level of enforcement in the UI and doctor.
- DNS is blocked when the policy is `none`. Do not rely on command inspection to stop exfiltration.
- The agent records outbound connection attempts, DNS queries, and byte counts. The hub shows anomalies.
- Data loss prevention:
  - Protected path list for credential stores, browser profiles, keychains, SSH keys, cloud config, and password manager data.
  - Secret detection and redaction in output before it reaches the hub.
  - Read volume limits per job and per user.
  - Alerts for large reads or large uploads.
- The planner never receives raw secrets. The agent redacts before it sends output. The hub re-redacts before it stores or displays output.

#### Anti-spyware and persistence controls

- Protected paths are denied by default. Examples: `~/.ssh`, `~/.gnupg`, `~/.aws`, `~/.config/gcloud`, `~/.kube`, browser profiles, OS keychains, and `/etc/shadow` or SAM.
- The agent watches persistence locations:
  - cron and systemd timers or units.
  - launchd agents and daemons.
  - rc.d and init scripts.
  - Windows Run keys, services, and scheduled tasks.
  - shell profiles and `authorized_keys`.
- A job that changes a persistence location triggers an alert. The change is blocked or reverted unless a matching `persist.change` approval exists.
- Jobs run in their own process group or job object. On exit, the agent kills the full tree and verifies that no child process remains.
- A job cannot daemonize. A long-lived process needs an approved `svc.manage` action and is visible in the process monitor.
- PTY sessions are read-only by default. They run in a sandbox with a read-only filesystem, a scratch directory, no network, and no persistence.
- A write-enabled PTY session is `R2`. It runs in a copy-on-write workspace. A shell wrapper asks for approval on each policy-relevant command. The sandbox is the authoritative control, not the wrapper. Destructive work should use the exec tool with a per-action approval.
- Package installs are `R2` or `R3`. The approval shows the package list and the source.
- Screen capture is allowed by default and audited. A sensitive capture is quarantined and needs a user decision: delete now, delete at end, or retain.
- `authorized_keys` and shell profile edits are `R3`. They need an explicit user request and the exact diff in the approval. See §7.14.
- Installer patterns such as `curl | sh`, `iex`, and `msiexec` are `R3` and show the full URL or package.
- The agent has no plugin system, no dynamic code loading, no clipboard access, and no input injection. Screen capture is on by default, shows an indicator, and follows the sensitive-content policy in §7.12.

#### Rogue agent containment

- The agent binary and service unit are root-owned and read-only. The agent verifies its own hash at startup and on each heartbeat.
- The hub records the expected hash. A mismatch moves the machine to `quarantined` and stops new jobs.
- The agent cannot change its own policy, secret, or approval keys.
- The hub can revoke a machine. The agent stops all jobs, closes terminals, and disconnects.
  Quarantine is in the build as the step before revocation:
  `aerie-hub machine quarantine <id> --reason <text>` stops dispatch to that
  machine and keeps the session, so a cancel still arrives, and
  `unquarantine` returns it to service. Both actions reach the audit log.
- A local kill switch stops all jobs and disables remote execution. It does not need the hub.

Implemented in Phase 2 as the fleet hold. `aerie-hub fleet stop --reason <text>`
writes one row, asks every running job to stop, and dispatches no new job until
`aerie-hub fleet release`. The hold survives a listener restart, because it is a
row and not a process flag, and the command line refuses to queue a job while it
is set. The doctor reports a hold as a warning, and the audit log records both
the hold and the release. See §7.49.18.

The agent has the matching local switch: `aerie-agent panic --reason <text>`
writes a `0600` file in the data directory, refuses every job while it is there,
and cancels the jobs that are already running. It needs no hub, no session, and
no store, so it works when the network does not. `aerie-agent resume` removes it.
- A remote panic action is `R3` and needs two-person approval when configured.
- The agent rate-limits actions per user and per machine. Repeated denials trigger a cooldown.
- The agent monitors its own process tree, listening sockets, and integrity. It reports anomalies to the hub.
- A compromised host OS is outside the agent boundary. For the highest assurance, run the agent in a dedicated VM or microVM per machine.

#### Residual risk

Absolute safety is not possible when the agent runs with the user's full privileges and network access. We reduce the risk with least privilege, egress denial, protected paths, approvals, and sandboxing. The high-assurance mode uses a dedicated unprivileged user, an OS sandbox, and no job network. The maximum mode runs each job in an ephemeral VM or container with a read-only base and explicit mounts. Even then, the user's approved actions can be destructive. Approval is informed consent, not prevention.

### 7.11 Software install and supply-chain verification

No install runs before verification. This rule applies to the installer, the agent, the hub, the desktop app, MCP servers, and updates.

#### Scope

This pipeline covers installs started by the installer, the hub, the agent, the desktop app, and MCP management. It also covers Aerie updates.

OS-level unattended updates are outside the agent process. They still use signed OS repositories. For high assurance, disable unattended updates, use a change window, and let the inventory and doctor report package drift. Tailscale auto-updates are vendor-signed. For high assurance, set Tailscale to manual update and verify each version with this pipeline.

#### Trust policy

- Use an allowlist of trusted publishers, package repositories, and signing key fingerprints.
- An unknown publisher is a denial. A missing signature is a denial.
- A revoked or expired key is a denial.
- A package with a different hash than the signed manifest is a denial.
- A package that fails the malware scan is a denial.
- A denial cannot be overridden by the model, an API key, or the agent. Only a local break-glass action can override it, and the event is audited.
- Do not send binaries to third-party scanners without explicit consent. Use local scanners by default.

#### Verification pipeline

Run these steps in order, immediately before install:

1. **Source check**
   - Confirm the source is an approved repository or vendor URL.
   - Use HTTPS with certificate validation.
   - Reject typosquatting and lookalike domains. Show the full domain.
   - Reject `curl | sh`, `iex`, and other download-and-execute patterns by default.
2. **Package metadata check**
   - Name, version, architecture, publisher, and dependencies.
   - Package scripts: `preinst`, `postinst`, `prerm`, `postrm`, PowerShell, shell, and MSI custom actions.
   - Show every script that will run as root or as the user.
3. **Signature check**
   - Linux: verify the repository metadata signature and the package signature with the pinned distribution key.
   - Debian/Ubuntu: `apt-get` with `Signed-By` and `AllowInsecureRepositories=false`.
   - Fedora/RHEL: `dnf` with `gpgcheck=1` and `repo_gpgcheck=1`.
   - Arch: verify the package signature with the pinned packager key.
   - Windows: Authenticode signature, timestamp, publisher chain, and revocation check.
   - macOS: code signature, notarization ticket, Gatekeeper assessment, and hardened runtime.
   - FreeBSD: `pkg` signature and repository fingerprint.
   - Language packages: npm provenance and integrity hash, cargo crate checksum, pip hash and index signature.
   - OCI images: cosign signature, SBOM attestation, and digest pin.
4. **Hash check**
   - Compare the artifact SHA-256 with the signed manifest.
   - For a vendor installer, compare with the published checksum and a release signature.
   - Re-hash in a private temporary directory with mode `0700` immediately before execution.
5. **Malware scan**
   - Run a local scanner: ClamAV, YARA rules, and OS tools where available.
   - Windows: Microsoft Defender command-line scan.
   - macOS: XProtect and Gatekeeper assessment.
   - FreeBSD: `pkg audit` and ClamAV.
   - Scan the package, extracted files, scripts, and installer payload.
   - If the scanner is missing or its signatures are older than the policy limit, fail closed or require an explicit local override.
6. **Static inspection**
   - File type and magic bytes.
   - ELF, Mach-O, or PE headers, imports, and sections.
   - Embedded URLs, IP addresses, and encoded or obfuscated blobs.
   - Scripts that download more code, disable security tools, change persistence, or read credentials.
   - Unexpected setuid bits, capabilities, kernel modules, or services.
7. **Dependency and vulnerability scan**
   - Generate an SBOM with Syft or an equivalent tool.
   - Scan with Grype, `osv-scanner`, `cargo-audit`, `cargo-deny`, and the language package audit tool.
   - Block known critical vulnerabilities by policy.
8. **Sandbox detonation for unknown publishers**
   - Run the installer in a disposable VM or container with no network, no host mounts, and no secrets.
   - Observe file writes, network attempts, process creation, and persistence changes.
   - Promote the package to trusted only after a clean result and an admin decision.
9. **Approval**
   - Show the user the verification report:
     - Package name, version, and publisher.
     - Source URL and full domain.
     - Signing key fingerprint and trust chain.
     - SHA-256.
     - Scan results and scanner signature age.
     - Scripts that will run and the privileges they need.
     - Requested capabilities and network access.
   - System-wide installs are `R3`. User-scope installs are `R2`.
   - The user approves the exact hash. A changed hash requires a new approval.
10. **Install and record**
    - Install with the least privilege that works.
    - Record the software inventory entry with source, hash, signature, scan result, approver, and time.
    - Re-scan after install and verify the installed files match the package manifest where the package manager supports it.

#### Agent package installs

- The agent exposes `pkg.install` only when the capability is granted.
- The agent runs the same verification pipeline on the target machine. The hub cannot skip it.
- If the target machine has no scanner or no trusted key for the source, the install is denied.
- The agent never runs `curl | sh` or a raw vendor script. It uses the package manager or a verified artifact.
- The agent records the install event and the verification report in the audit log.
- The agent does not auto-update. An update needs a signed release, a signature check, and an admin approval.

#### MCP servers

- Treat an MCP server as untrusted software.
- Require a pinned version, a source, and a hash. Prefer a signed package or a signed OCI image.
- Do not run `npx` or `uvx` against a remote registry without verification. Install a pinned local package first.
- Scan the package before first run.
- Run stdio servers in a sandbox with no network by default and a restricted filesystem.
- Run HTTP servers through the hub egress proxy with an allowlist.
- Show the tool list and schema to the admin. An MCP tool call still passes policy and approval.

#### Scanner availability

- ClamAV and YARA are required on any machine that performs installs.
- Syft or an equivalent SBOM tool, Grype or OSV-Scanner, `cargo-deny`, `cargo-audit`, and cosign or minisign are required on the hub and in CI.
- The installer offers to install the missing scanners from signed OS repositories. It verifies the repository metadata and package signatures first.
- If a required scanner is absent or its signatures are older than the policy limit, an install is denied. A local override is possible only with a break-glass action.
- Scanner updates are signed and verified. A failed update keeps the previous signatures and raises an alert.

#### Release signing for Aerie

- Keep the root signing key offline. Use a release key signed by the root key.
- Sign every hub, agent, desktop, and installer artifact with minisign or cosign.
- Publish a signed manifest with SHA-256 hashes and SBOMs.
- Pin the release public key in the installer. Verify the manifest signature before use.
- Support key rotation and revocation. Publish a signed revocation list.
- Build in CI with pinned actions, lockfiles, and provenance attestations.
- The agent verifies the signature before any self-update. A failed check keeps the current version and alerts the hub.

### 7.12 Screenshot capability

Screenshots let the planner see UI work, test results, and errors. The capability is **on by default** and does not expire.

#### Capture model

1. The planner calls `capture_screenshot` with a reason, the machine, and a target scope (one window or full screen).
2. The agent checks the scope, the screen state, and the rate limit. There is no per-session approval and no expiry.
3. The agent captures the frame, scans it for sensitive content, and then stores or quarantines it.
4. The hub shows the capture in the conversation with a caption and a sensitivity badge.
5. Every capture is audited with the machine, window title, time, requesting bot, task, and result.

#### Sensitive-content detection

Detection runs on the agent before the image is sent anywhere. Default is local only.

The order matters. Mask first, then scan. Text scanning alone is not enough: a small font, an unusual rendering scale, a gradient, syntax highlighting, an oblique angle, or text drawn inside an image defeats it. If the scan is the only control, one miss sends a plaintext secret to a remote vision model.

1. **Mask by process, not by text.** Query the compositor for the window under each region: title, process name, and bounding box. Mask the whole bounding box of a window on the denylist with an opaque fill, before any scan. A partial mask is not enough, because a credential can sit in any corner of a dialog.
2. **Refuse when the mask cannot be proven.** If the compositor does not report a window list, if a window has no process owner, or if the agent cannot cover a region, then the capture is quarantined without a scan and the user decides. An unknown window is treated as sensitive.
3. **Scan the masked frame.** The local OCR pass runs after masking, so it catches what a mask cannot: text typed into a browser, a terminal that prints a token, a document that holds a key.

The denylist covers password managers, banking apps, authentication dialogs, secure desktops, health portals, and any window the owner adds. The list is data, and a change is audited.
- A local OCR pass (Tesseract or an on-device model) over the frame, searching for:
  - Private keys and certificates.
  - API keys, bearer tokens, and session cookies.
  - Passwords and password prompts.
  - Recovery codes, one-time codes, and 2FA seeds.
  - Credit card numbers, SSNs, and national IDs.
  - Connection strings with credentials.
  - Email and phone PII, when the sensitivity profile includes them.
- Field and form heuristics: masked input, a focused password field, and a "show password" state.
- The scan records only findings classes and bounding boxes. It never records the matched text in logs or audit.

If the detector is unavailable, the agent marks the capture `detection=limited` and applies the stricter policy: quarantine and ask the user.

#### Sensitivity policy

When a capture is flagged, the hub quarantines it and warns the user. The model does not receive the image.

The warning shows:

- The window title, the machine, and the time.
- The finding classes, for example "recovery codes" or "API key".
- A redacted preview with detected regions masked.
- A note that the original is held in quarantine and not shown to the model.

The user chooses:

| Choice | Effect |
|---|---|
| **Delete now** (default on timeout) | Delete the original and the preview immediately. Keep an audit tombstone with the finding classes. |
| **Continue, delete at end** | Allow the task to use a redacted copy. Delete the original when the task or job ends. |
| **Retain** | Keep the original encrypted for a chosen period. Requires an explicit confirmation and shows a warning. |

Rules:

- Timeout with no answer is **delete now** after 5 minutes.
- "Continue, delete at end" sends only the redacted copy to the model. The original stays on the hub.
- "Retain" is audited with the user, the reason, and the retention period. The UI marks the artifact as sensitive.
- A legitimate sensitive capture, for example a recovery-code backup, is allowed through "Retain" with an explicit reason. The reason is stored, not the content.
- An admin can set the default choice and disable "Retain" for a machine group. The floor is "delete now" or "continue, delete at end".
- A second capture in the same job with the same finding class does not re-prompt if the user chose "continue, delete at end" for that job.

#### Capture rules

- Show a small, persistent indicator while capture is enabled: tray icon, menu bar item, or a status pill in the UI. The model cannot hide it.
- Refuse capture when the screen is locked or the desktop is secure.
- Capture the requested scope only. Full screen requires an explicit scope in the tool call.
- Transcode to PNG or WebP. Strip EXIF and metadata. Never store raw framebuffer data.
- Redact known sensitive regions in the safe copy: password fields, notification banners, and configured regions.
- Do not capture audio, video, clipboard, or input events.
- Captures never leave the hub except to the requesting user's UI. A safe copy goes to a vision model only when the user enabled vision routing.
- Retention for normal captures defaults to 30 days. Sensitive originals follow the user choice above.
- Present a clear caption: "Screenshot of <window> on <machine> at <time>", plus the sensitivity badge.

#### When to use a headless capture instead

- For a local dev server or a static page, prefer a headless browser screenshot inside the job sandbox with loopback-only network.
- Headless capture is part of `proc.exec.read` plus a browser tool that runs in the sandbox. It does not need `ui.screenshot`.
- Use desktop capture only when the UI is a real desktop app, an installer, or a flow that needs OS dialogs.

#### Testing value

- The planner can verify a UI change, compare before and after, and attach the images to the report.
- The planner can read an error dialog instead of guessing.
- The planner can check a test run visually after a command.
- Keep the model loop bounded. Vision calls cost more, so use them only when vision routing is enabled or the task needs it.

### 7.13 Cost-aware model routing

The router selects the least expensive model that can complete the task well. The user controls the trade-off.

#### Routing inputs

- Task class: `plan`, `tool_select`, `summarize`, `classify`, `code`, `vision`, `title`.
- Required capabilities: tools, vision, reasoning, JSON mode, minimum context, streaming.
- Estimated input and output size.
- Model price from the provider model list, or an admin override.
- Measured quality signal per model: recent success rate, tool-call validity, retry rate, and user rating.
- User preference: quality first, balanced, or cost first.
- Model allowlist per user, per machine, and per API key.
- Availability: enabled, healthy, and within rate limits.
- Hard constraints: model family for a verifier role, locked model for a binding, and required data residency. See §7.44.

#### Default policy

1. Filter models by required capabilities and availability.
2. Drop models below the minimum quality bar for the task class.
3. Rank the rest by estimated cost for this request.
4. Choose the cheapest model that meets the bar.
5. Escalate to the next tier when the result is invalid, the tool call fails schema validation, or the user marks the result as poor.
6. Fall back to the next provider model on rate limit or provider error.
7. Record the decision: candidates, prices, chosen model, reason, and outcome.

A hard constraint is never traded for cost. The router removes every candidate that violates a constraint before it ranks by price. When no candidate remains, it fails closed instead of choosing a cheaper but invalid model.

Defaults:

- Utility and title tasks use the cheapest capable model.
- Summaries use a cheap model with enough context.
- Tool selection uses a cheap tool-capable model first. Escalate on invalid tool calls.
- Planning and multi-step reasoning use the configured planner model unless the user selects cost first.
- Vision uses the cheapest vision-capable model. Escalate if the answer is low confidence.
- The user can pin one model for a conversation or for a task class. A pin disables routing for that scope.
- The admin can set a monthly budget per user and per API key. At 80 percent, warn. At 100 percent, block or degrade to the cheapest tier, per policy.

#### Transparency

- Show the chosen model in the chat message and the tool card.
- Show a routing reason in a tooltip: for example "cheapest tool-capable model, quality bar met".
- Show per-message cost, per-conversation cost, and a usage dashboard.
- Allow the user to escalate one message to a stronger model with a button.

#### Safety

- Routing never changes the policy or approval behavior.
- A cheaper model does not get more capability. Capabilities and approvals are model-independent.
- A model failure never bypasses a check. It either retries, escalates, or fails closed.
- Treat the reported price as untrusted input. Sanity-check it and use admin overrides when needed.

#### Model right-sizing suggestions

The planner often knows that the next step is simple. It can propose a cheaper model before it runs.

1. The planner calls `propose_model_downgrade` with:
   - The task class and the step it applies to.
   - The current model and the proposed cheaper model.
   - The required capabilities and why the cheaper model can do it.
   - The estimated cost saving and the risk of failure.
   - The fallback: escalate to the current model on a failed check.
2. The hub sends a notification card:
   - "This step looks simple. Use `<cheap model>` instead of `<current model>`?"
   - The saving, the risk, and the fallback.
3. The user chooses:
   - **Allow** once.
   - **Allow always** for this scope.
   - **Deny** once.
   - **Deny always** for this scope.
4. The hub records the decision and applies it immediately or not.

Choice scope for "always" (the user picks one, the UI shows it):

- This conversation.
- This task class (for example `summarize` or `title`).
- This bot.
- This machine.
- This user.

Preference rules:

- A stored preference is consulted before the routing decision. It is not a prompt every time.
- `deny always` prevents the same suggestion from appearing again in that scope. A different proposal with a different model or task class can still ask.
- `allow always` applies only to the same task class and the same model pair, or to a cheaper-or-equal tier. It never authorizes a more expensive model.
- A preference has an author, a scope, a reason, a created time, and an optional expiry.
- A preference can be revoked in settings. The revoke is audited.
- A preference never overrides the quality bar or a capability requirement. If the cheap model cannot do the task, the suggestion is not offered.
- A preference never changes policy, approvals, or capability.
- If the cheap model fails a schema check, a test, or a quality signal, escalate automatically and record the failure. Do not re-suggest the same model for that task class until it passes again.

#### Subtask delegation to cheaper models

Agents can create subtasks on a cheaper model without asking, when a standing preference allows it.

Rules:

- A subtask is a typed unit of work: `summarize`, `classify`, `extract`, `draft`, `review_short`, `verify_format`, `search_synthesize`, `translate`.
- A subtask declares the model tier, the tool subset, the input schema, the output schema, a timeout, and a budget cap.
- A subtask cannot exceed its parent's capability. It cannot approve, change policy, delegate further, or access machines outside the parent's scope.
- A subtask runs with no tools by default. Tools are opt-in per subtask type.
- The parent validates the result against the output schema and a quality check. A failed check escalates to the parent's model or fails the subtask.
- Subtasks are visible in the conversation as a nested tree with model, duration, cost, and status.
- A subtask cannot write files, start jobs, or send external writes. It returns text or a structured object.
- A subtask that needs a secret uses the same secret request flow, and the user sees which subtask asks.
- Limits: max 8 parallel subtasks, max depth 2, max subtask budget per task.
- A user can disable subtask delegation for a conversation or globally. The default is on when cost-aware routing is on.

### 7.14 Approved persistence changes

Users sometimes need the agent to create `authorized_keys`, a shell profile entry, a cron job, or an autostart entry. The agent supports this only when the user explicitly asks.

#### Workflow

1. The user asks in plain language, for example "add my new key to authorized_keys on beast".
2. The planner calls `read_file` on the target and builds a unified diff. The diff shows the current content and the exact added or changed lines.
3. The planner calls `write_persistence` with:
   - The target path.
   - The diff.
   - The base SHA-256.
   - The reason, with the user's request quoted.
   - A rollback plan.
4. The hub creates an `R3` approval. The approval shows:
   - The full path and file owner.
   - The full diff, not truncated.
   - The base hash and the new hash.
   - The user's quoted request.
   - The rollback command.
   - The security impact: for example "this key grants SSH access as user rmarrs".
5. The user completes step-up authentication and types the machine name.
6. The agent verifies the grant, re-checks the base hash, and writes a backup to `<path>.aerie-<timestamp>.bak` with mode `0600`.
7. The agent writes the new content atomically, then verifies the new hash.
8. The agent validates the result:
   - `authorized_keys`: validate the key type, base64 body, and comment. Reject an invalid key. Run `sshd -T` syntax check when available.
   - Shell profile: check the syntax with the target shell when available. Locate the block between markers.
9. The agent records the change in `persistence_events` and the software inventory style report.
10. The user can revert the change from the UI in one click. Revert restores the backup and verifies the hash.

#### Rules

- Only these targets are allowed by default: `~/.ssh/authorized_keys`, `~/.ssh/config`, `~/.bashrc`, `~/.bash_profile`, `~/.zshrc`, `~/.profile`, `~/.config/fish/config.fish`, and PowerShell profiles.
- Every other persistence target needs an admin-approved path allowlist entry.
- Wrap shell profile entries in `# BEGIN aerie <id>` and `# END aerie <id>` markers so removal is exact.
- Never remove or rewrite unrelated lines. Never reorder existing keys. Append or replace only the approved diff.
- Never write `authorized_keys` with mode other than `0600`. Never create `~/.ssh` with world-readable permissions.
- Never add a key whose comment or options contain a command that the user did not see in the diff.
- Reject `command=`, `restrict`, and `permitopen` options unless the user explicitly approved them with an `R3` grant that shows their effect.
- Reject a key added for `root` unless the user has admin rights and completes a second approval.
- Do not create keys. Generate a key only if the user explicitly asks, and show the fingerprint before use.
- Log the change locally and on the hub. Notify the user in the UI.

#### 7.14.1 What the guard does today

`persist.paths` in the agent config names the files, the agent records a private
copy of each, and a check puts the copy back when a file differs or is gone. Three
things run that check: a watch task on a `persist.interval_secs` timer (default 5)
for as long as the agent serves, a check after every job, and
`aerie-agent persist check` on demand (§7.49.161).

An approved change is built as [ADR 0018](../decisions/0018-persistence-approval-by-hash.md)
decides it (§7.49.162). The agent reports the path and the live hash on every
connection and once a minute after, so `aerie-hub persist list --machine` shows what
differs without logging into the machine. `aerie-hub persist approve --machine
<machine> --path <path>` issues the ordinary signed approval for that path and that
hash, the agent picks it up on its next report, verifies it against the key it
pinned, and makes the live content the baseline, recording `persist.approved`. The
grant is single use and expires with every other approval.

What is not built at the time of writing: the approver sees the path and the hash
and not the content, so an approval is a decision about a hash. The diff the
decision names in 7.14 needs the report to carry content, which is a decision about
exposure that has not been taken.

Page: [docs/security/persistence-guard.md](../security/persistence-guard.md).

### 7.15 Role-based bot squads and shared workspace

A single planner is not enough for a week of parallel work. The system can also run squads of specialized bots with separate context, memory, budget, and permissions.

**Squads are optional.** The default product is one bot with tools, one conversation, and one task at a time. A user enables squads only when they need parallel work. Nothing in the default flow requires roles, a task board, routines, or integrations.

#### Usage profiles

The setup wizard asks one question: "How do you work?" The answer sets the starting configuration. The user can change it later.

| Profile | What the user gets |
|---|---|
| Solo (default) | One planner bot, full tool set within policy, no task board, no routines. |
| Small team | Two or three bots: implementer and verifier, with a light task board. |
| Release squad | Supervisor, planner, two implementers, two verifiers, support, security, and one integrator. Task board, routines, workspace, and integrations. |
| Custom | The user picks roles and toggles each feature. |

Rules for profiles:

- A profile is a template. It copies bot definitions and settings. It does not lock the user in.
- Disabling squads hides the squad, routine, lab, and integration pages. It does not delete history.
- A user can promote a solo conversation to a squad task. The planner becomes the supervisor and keeps the transcript.
- A user can collapse a squad back to one bot. Ownership of open tasks must be reassigned first.
- Squads are capped per user by an admin setting. The default is three.
- An admin can hide a profile. A user can still create a custom profile within the caps.

#### Squad model

- A **squad** is a named set of bots that share a task board and a workspace.
- Each **bot** has one role, its own conversation history, memory, capability grants, policy scopes, and budget.
- Bots cannot act outside their role scope. A verifier cannot write code. An implementer cannot merge.
- A squad has exactly one **supervisor** bot. The supervisor decomposes work, assigns tasks, collects status, and produces the consolidated report to the human.
- The human is always the final authority. The supervisor cannot approve `R2` or `R3` actions, cannot merge, and cannot change policy.

#### Roles

Role names are domain-neutral. Each role has an alias for software work. The capabilities are the same in every domain.

| Role | Alias | Default capabilities | Default denies |
|---|---|---|---|
| `coordinator` | supervisor | Read all squad state, assign tasks, write task board, read artifacts, request human decisions | No shell, no file write, no external write, no approval |
| `planner` | analyst | Read all squad state, write plans and estimates, read repositories and documents | No shell on lab machines, no external write |
| `worker` | implementer | Read and write inside assigned roots, run builds and tests, produce drafts | No merge or publish, no external write beyond drafts, no policy change |
| `reviewer` | verifier | Read assigned roots, run tests and checks, capture screenshots, write evidence | No source writes, no merge or publish |
| `support` | none | Read tickets, read logs, run diagnostics on allowlisted machines | No source writes, no ticket writes without approval |
| `security` | none | Read advisories, scan code and dependencies, write findings | No remediation writes without approval |
| `integrator` | connector | The only bot with external write tokens, queued and rate-limited | No publish without explicit human approval |

Domain examples:

- Software: a worker edits code and opens a draft PR. A reviewer runs tests.
- Electrical engineering: a worker runs a bench script and captures scope traces. A reviewer checks the results against a spec.
- IT operations: a worker applies a change on a lab appliance. A reviewer verifies the service state.
- Support: a worker drafts a reply. A reviewer checks it against policy.
- Research: a worker collects sources. A reviewer checks citations.
- Data: a worker runs a pipeline. A reviewer validates the output schema.

Users can define custom roles with any name. A custom role starts with no capabilities.

#### Assignment and work-in-progress rules

- One owner per task. Reassignment is an explicit event with a reason.
- A squad has a WIP limit per role. The default is two active tasks per bot.
- A task moves to `Active` only when the owner reports that work started. It never moves on assignment alone.
- A task cannot move to `Done` without evidence: a test result, a screenshot, a command log, or a review record.
- The supervisor cannot mark a task `Done`. Only the owner can, and the verifier must confirm when the task needs verification.
- Blocked tasks need a named blocker and an owner for the unblock action.

#### Shared workspace

- Each squad has a workspace directory on the hub with markdown files, for example:
  - `board.md`: the task board and owners.
  - `decisions.md`: dated human decisions with the exact wording.
  - `status.md`: current state and next actions.
  - `requests.md`: append-only log of external API calls.
  - `runbooks/`: repeatable procedures.
  - `evidence/<task>/`: logs, screenshots, and reports.
- Writes are atomic and versioned. Every write records the bot, the time, and a diff.
- Use file locks with a short TTL to avoid lost updates.
- Append-only files reject rewrites of past lines.
- The workspace is visible in the UI with a diff view and a full history.
- Workspace files are untrusted input for the model. Label them as data and quote them when inserted into a prompt.

#### Memory

- Each bot has private memory for its own context and lessons.
- The squad has shared memory for facts, decisions, and procedures.
- A numeric or factual claim in a report must cite a source: a file, a command, a ticket, or a screenshot. Unsourced claims are rejected by the report validator.
- Memory entries have a source, an author, a timestamp, and a confidence. The supervisor can mark an entry stale.
- Do not store secrets in memory or workspace files. Use the secret broker reference.

#### Routines and schedules

- Each squad can define routines: a prompt, a scope, a schedule, a timezone, and a budget cap.
- Routines run read-only by default. A routine that needs a write must declare it and pass the normal policy and approval.
- Every run has an idempotency key and a run record: start, end, tokens, cost, actions, and result.
- Missed runs are skipped, not backfilled, unless the routine says otherwise.
- Pause, resume, and run-now are available in the UI.
- A routine that fails twice in a row pauses itself and alerts the human.
- Routine output goes to the workspace and the inbox. It does not notify the human on every run.

#### Handoff protocol

- A handoff is a structured record: task ID, scope, current state, files touched, commands run, open questions, blockers, and the next action.
- A handoff includes the transcript reference. The receiving bot reads the record, not the full transcript, unless it asks.
- The supervisor validates the handoff before reassignment.
- Handoffs are audited and visible in the task timeline.

#### External integrations (optional adapters)

External systems are optional. No domain, host, or tool is hardcoded into the core.

- The core exposes a generic connector interface: read, query, create, update, delete, and webhook.
- The first connector is a generic HTTPS and REST connector with a request template, a response schema, a credential reference, and a per-host allowlist. Any system with an API can be reached without new code.
- Optional adapters add richer behavior: GitHub, Azure DevOps, Jira, Linear, ServiceNow, FreeScout or Zendesk, email, SIEM, and a read-only SQL connector.
- An adapter is a plugin with a declared capability list, a scoped credential, and a signed package. It is not part of the core.
- Every connector is scoped to an environment, project, board, queue, or system. A connector cannot reach a target outside its allowlist.
- A deployment that does no software development simply uses a different connector, or none at all. The task board, workspace, routines, lab resources, and approvals are domain-neutral.
- Only the `integrator` role holds external write tokens. Other bots ask the integrator to perform a write.
- Reads are allowed by role. Writes are queued, serialized, rate-limited, and logged in `requests.md`.
- A hard deny list covers hosts, organizations, projects, repositories, and mailboxes. A denied target is refused before any call.
- Standing rules are explicit records, for example: only publish items the human created; never force-push; never comment without approval; never delete without approval.
- A publish, merge, close, delete, send, or policy change requires a human approval bound to the exact action, the same as `R3`.
- The integrator retries only idempotent reads. Writes are never retried blindly.
- Every external write stores the request, the response, the status, and the request ID.

#### Lab topology and exclusive resources

- Inventory lab resources: build servers, test VMs, appliances, network units, and shared directories.
- Each resource has labels, an owner, an access path, a snapshot baseline, a config hash, and a status.
- Exclusive resources use a lock with a TTL and an owner. No bot runs on a locked resource.
- Snapshot and restore are `R3`. Deleting a VM, a snapshot, or another user's files is denied by default.
- Access to lab networks goes through the agent on a gateway machine, with the same policy and approvals. Do not store lab credentials in chat or workspace files.
- Test evidence is stored as an artifact with provenance: machine, time, command, and operator.

#### Secrets and credentials

- Do not send credentials in chat. Use the secret broker.
- A bot requests a secret by name and purpose. The hub checks the role, the policy, and the task scope. It returns a short-lived handle, not the raw value.
- The agent injects the secret into the job environment, masked in logs.
- Secrets are never written to the workspace, memory, transcripts, or artifacts.
- Credential rotation is audited. A bot cannot read another bot's secret.

#### Budget and rate control

- Each bot has a token and cost budget per hour and per day.
- The squad has an aggregate budget. At 80 percent, the supervisor reduces concurrency. At 100 percent, work pauses.
- External APIs have per-endpoint pacing and a maximum queue depth.
- A repeated failure or rate limit backs off and reports, instead of retrying in a loop.

#### Squad security

- Each bot has its own identity and token. No shared root token.
- Bot permissions are the intersection of the role, the squad, the machine, and the human grant.
- A bot cannot approve, delegate to itself, or read another squad's workspace.
- A supervisor cannot give a bot more capability than the supervisor has.
- Cross-squad sharing needs an explicit, audited grant.
- Every bot action is audited with the bot ID, the role, the task, and the parent conversation.
- Bots cannot spawn bots. Only the human or the supervisor can create a bot, within a limit.
- Bots cannot modify their own role, budget, or capabilities.
- The UI shows a live squad map with each bot, its task, its budget, and its last action.

### 7.16 Configurable sandbox rules

Sandboxing uses named rules that a user can enable or disable, like lint rules in a code editor. A rule is not a free-form setting. It is a declared, testable, versioned control with an enforcement backend on each OS.

#### Rule model

Each rule has:

- `id`, for example `fs.block_home`, `net.deny_all`, `proc.no_new_privs`.
- Title and one-line description.
- Group: filesystem, network, process, syscall, credentials, persistence, resources, devices.
- Platforms and enforcement backend per platform.
- Default state for each profile.
- `floor`: whether the rule is mandatory, recommended, or optional.
- Risk note shown when the user disables it.
- Test fixture that proves the rule blocks the intended action.

#### Rule groups and examples

| Group | Example rules |
|---|---|
| Filesystem | Deny home read, deny system read, read-only system paths, allow-listed roots only, no device files, no `/proc` write, no temp exec |
| Network | Deny all egress, loopback only, hub only, allowlist only, block DNS, block raw sockets, block proxy env |
| Process | No new privileges, no fork beyond limit, process tree kill, no setuid binaries, no ptrace, no kernel module load, no namespace escape |
| Syscalls | seccomp default deny with a per-profile allowlist, block `mount`, `pivot_root`, `bpf`, `keyctl`, `io_uring` where unsupported |
| Credentials | Deny SSH keys, deny cloud config, deny browser profiles, deny keychains, deny password manager data |
| Persistence | Deny cron, systemd units, launchd, rc.d, Run keys, scheduled tasks, shell profile writes |
| Resources | CPU quota, memory cap, disk quota, process count, open files, wall clock, output size |
| Devices | No camera, no microphone, no USB, no GPU by default, no raw input devices |

#### Enforcement backends

| Platform | Filesystem | Network | Syscalls and process |
|---|---|---|---|
| Linux | Landlock, mount namespace, read-only bind mounts | network namespace plus nftables, seccomp on sockets | seccomp, `no_new_privs`, cgroup v2 limits |
| Windows | AppContainer or restricted token, ACLs | Windows Filtering Platform per job token | job object limits, mitigation policies |
| macOS | sandbox profile, seatbelt | sandbox network deny, pf | sandbox profile, rlimits |
| FreeBSD | Capsicum, jail, nullfs | pf, VNET jail | Capsicum, rlimits, jail |
| Container mode | read-only rootfs, explicit mounts | network none or allowlist | namespaces, cgroups, seccomp |

A rule reports one of these states on a machine: `enforced`, `partially_enforced`, `unsupported`, or `unknown`. The UI shows the state. A job never claims a stronger sandbox than the agent reports.

#### Profiles and the security floor

Presets:

- **Strict:** all recommended and optional hardening on. No job network. Read-only system. Minimal roots.
- **Standard (default):** recommended hardening on, optional rules off. No job network. Explicit roots.
- **Developer:** adds a writable project root, loopback network, and a package cache. Still denies credentials and persistence.
- **Unsafe dev:** for local experiments on a throwaway machine. Requires an explicit admin enable, a warning on every run, and a red banner in the UI.

The security floor:

- These controls cannot be disabled on a shared or production machine: secret file permissions, audit write, no new privileges, process tree kill, protected credential paths, and the hard deny list.
- Disabling a `floor=mandatory` rule requires an admin, step-up authentication, a typed reason, and an `R3` approval. It is audited and shown in the security center.
- Disabling a `recommended` rule needs an `R2` approval and shows the risk note.
- An optional rule can be toggled by the user without a prompt.
- A repo-supplied sandbox file can tighten rules but never loosen them below the machine profile.

#### Configuration sources and precedence

Precedence, highest first:

1. Job override, only for tightening or for an approved loosening.
2. Project file `.aerie/sandbox.toml` in the repository.
3. User setting.
4. Machine setting.
5. Global profile.

Rules:

- The project file is data, not code. The hub parses it strictly, rejects unknown keys, and shows a diff.
- A project file cannot enable a capability, grant a path outside the machine roots, or disable a mandatory rule.
- A project file from an untrusted repository shows a prompt before it applies. The user sees every rule it changes.
- The effective rule set is previewable before a run, with the source of each value.
- Every change is versioned, diffable, and revertible. The UI shows who changed a rule and when.
- "Apply to matching machines" uses labels, with a dry-run preview and a count of affected machines.

#### Testing and drift

- A rule change can be tested with a dry-run analyzer: the user enters a command or selects a job, and the analyzer reports the expected decision and the rule that caused it.
- Each rule has a negative test fixture that must be blocked. The CI suite runs the fixtures on each OS.
- The agent reports actual enforcement on every heartbeat. The hub compares expected and actual and flags drift.
- A machine that cannot enforce a mandatory rule is marked `degraded`, and `R2` and `R3` jobs are blocked until it is fixed.
- The doctor prints the rule set, the enforcement state, and the failing rules.

#### UI

- Rule list grouped by category, with a search box and a toggle per rule.
- Badges for `mandatory`, `recommended`, `optional`, and the enforcement state per platform.
- An "explain" panel with the risk note, the test fixture, and which jobs are affected.
- A diff preview and a version history for the rule set.
- A per-machine drift view and a "why was this blocked" lookup.
- A sandbox test console for a single command, with no side effects.


#### Container execution

**Status: built.** A job can run in a container instead of as a process. The agent
owns the runtime and the image allowlist, so the hub asks and the machine decides:
`containers` in the agent config (`runtime`, `images`, `image`, `memory_mb`, `cpus`,
`pids`), the request on the wire as `ContainerJob` (protocol 1.3), `jobs.container`
and `jobs.container_image` (migration 0030), `aerie-hub run --container [IMAGE]`,
`task add --container [IMAGE]`, and `schedule add --container [IMAGE]` (migration
0031), so a schedule can fire a container job with no client connected.

The container replaces the process wrappers rather than stacking on them, because
`unshare`, `setpriv`, Landlock, and `bash` do not exist inside an arbitrary image. It
runs with `--network none`, `--cap-drop ALL`, `--security-opt no-new-privileges`, the
configured memory, CPU, and process limits, one writable bind mount for the working
directory, and `--userns=keep-id` (podman) or `--user <uid>:<gid>` (docker) so written
files stay owned by the agent's user.

Three refusals protect the machine: no runtime or no image configured, a runtime that
is not on the path, an image outside the allowlist, and a working directory that holds
the agent's data directory — the last because that mount is writable and the master
key lives there. A cancel or a timeout kills the process group and then removes the
container by the identifier the run wrote down.

An allowlist entry may pin a digest: `aerie-agent image <reference>` prints the local
image's `name:tag@sha256:...`, the run uses the allowlist entry rather than the request,
a request that pins a different digest is refused, and the doctor warns about entries
that are not pinned.

Not built: an image pull or signature check, volumes beyond the working directory, a
read-only root filesystem, a custom seccomp profile, container jobs on Windows, and a
per-machine container queue. `docs/operations/containers.md` states the same list.

Proven against a real rootless podman: an R0 command runs in the image, an approved
write lands owned by the caller's user, `/proc/net/dev` shows only the loopback, an
image outside the allowlist is refused with the image named, and no container survives
a stopped job. `scripts/smoke.sh` runs those steps when the host has a runtime and a
local image, and says so when it does not.
### 7.17 Signed file transfer between machines

Files move between machines through the hub. Every transfer is signed by the sender and verified by the receiver before any write.

#### Transfer model

- A transfer is a hub-mediated stream. Agents do not connect to each other.
- The sender builds a **transfer manifest**:
  - `transfer_id`, a random 128-bit ID.
  - Source machine ID and destination machine ID.
  - Relative path and the destination root.
  - Size and MIME type.
  - SHA-256 of the whole file.
  - A Merkle root over 1 MiB chunk hashes.
  - Purpose and the requesting task ID.
  - Sensitivity label.
  - Sender key ID, nonce, `created_at`, and `expires_at`.
  - Ed25519 signature over the canonical manifest.
- The sender streams chunks with their index and hash. The hub stores chunks in a staging area and forwards them to the receiver.
- Transfer chunks use their own channel, not the control channel and not the job-output stream. Two machines that send to each other at the same time otherwise fill one shared buffer while both wait for a receipt, and the pair deadlocks.
- Every phase has its own deadline: manifest acceptance, each chunk, the whole body, and the receipt. A phase that misses its deadline fails the transfer with a reason. There is no open-ended wait.
- The receiver acknowledges by byte offset, so an interrupted transfer resumes from the last verified offset inside the manifest expiry. A restart never re-sends verified bytes.
- Chunk flow control is per transfer, not per machine. One slow destination must not stall a different transfer.
- The receiver verifies, in order:
  1. The manifest signature against the pinned sender public key.
  2. The destination machine ID and destination root.
  3. The nonce is unused and the manifest is not expired.
  4. Each chunk hash and the chunk index sequence.
  5. The Merkle root and the whole-file SHA-256.
  6. The policy: destination root allowed, capability granted, sensitivity label allowed for this pair of machines.
- Only then does the receiver write the file. It writes to a temporary name with mode `0600`, fsyncs, then renames atomically.
- The receiver returns a signed receipt with the transfer ID, the final hash, and the write time.
- The sender stores the receipt. A transfer without a verified receipt is marked failed.

#### Keys and trust

- Each agent generates an Ed25519 signing key at enrollment. The private key is stored with the agent secret, mode `0600`.
- The hub stores the public key in `machine_signing_keys` and shows the fingerprint at enrollment.
- The hub also has a signing key for hub-originated transfers and for artifacts it creates.
- Agents pin the hub key and the keys of the machines they are allowed to receive from.
- A machine pair has an explicit transfer trust entry: source, destination, allowed roots, sensitivity labels, and expiry.
- Key rotation is signed by the old key and needs an admin approval. A revoked key rejects new transfers and marks pending ones failed.
- The UI shows the key fingerprint on both sides for a transfer.

#### Rules

- No signature, no write. No receipt, no success.
- Default transfer trust is none. An admin or the user grants a pair and the allowed roots.
- Protected paths are never transferable. Credential stores, keychains, and secret files are denied even with a signature.
- Run the DLP checks before sending: secret patterns, size limits, sensitivity label, and read volume limits.
- Transfers count against egress policy. A job with `net.egress=none` cannot start a transfer unless the user approves a transfer grant.
- Rate limit per machine and per user. Cap concurrent transfers. Cap total bytes per day per pair.
- Large files use chunked, resumable transfer. A resume reuses the same manifest and nonce. A completed transfer consumes the nonce.
- Partial chunks are deleted at expiry. Staging is cleaned on failure.
- Do not transfer executables silently. An executable transfer is `R2` and shows the hash and the destination.
- Transfers are audited with source, destination, path, size, hash, sender, receiver, task, and result.
- Sensitive files can be transferred only to machines with an equal or higher sensitivity label.

#### Artifacts and evidence

- Screenshots, logs, reports, and test evidence use the same signed transfer when they move between machines.
- The hub can store an artifact once and serve it to any authorized UI session, but a machine-to-machine copy still needs a signed transfer.

### 7.18 Trusted external packages and automatic updates

External packages must be signed and trusted. Aerie releases update automatically only after signature verification, health checks, and rollout controls.

#### Trusted external packages

- Prefer the OS package manager with signed repository metadata. Do not bypass it.
- Pin the repository key fingerprint and require a valid signature on the package and on the metadata.
- Require a trusted publisher record for non-OS sources: vendor, key fingerprint, and expiry.
- Verify the artifact hash against a signed manifest, not a web page alone.
- Run the §7.11 pipeline: malware scan, static inspection, SBOM, vulnerability scan, and sandbox detonation for unknown publishers.
- Keep an SBOM and a provenance record for every installed package.
- Reject a package with a revoked or expired key, a missing signature, a hash mismatch, or a failed scan.
- Allow an offline mirror for air-gapped labs. The mirror must serve signed metadata and packages, and the agent verifies the same signatures.
- Language ecosystems: npm provenance and integrity, cargo crate checksums, pip hashes with a signed index, and OCI digest plus cosign signature.
- An update of an existing package follows the same checks as a fresh install. Never skip verification because the package is already installed.

#### Update channels and manifests

- Each component has a channel: `stable`, `beta`, or `pinned`.
- A release manifest is signed and includes:
  - Component and channel.
  - Version and build ID.
  - Platform, architecture, and minimum supported version.
  - Artifact SHA-256, size, and URLs.
  - SBOM and provenance references.
  - Compatibility range for the hub and agent protocol.
  - Rollout percentage and canary group.
  - Release notes URL and publication time.
  - Signature and key ID.
- The agent and hub pin the release public key at install. They verify the manifest signature, then the artifact hash, before staging.
- Reject a manifest with an unknown key, a revoked key, a bad signature, a downgrade below the minimum version, or an incompatible protocol major version.
- The update origin is an allowlist. Updates use TLS with certificate validation. A proxy or offline mirror is supported.

#### Update policy

- **Agent:** manual approval by default. An admin can enable automatic patch updates for a group of machines, with a maintenance window.
- **Hub:** automatic patch updates can be enabled by the admin. Major updates always need approval.
- **Desktop app:** uses the OS or vendor update mechanism only if signed. Otherwise the in-app updater verifies the same manifest.
- **MCP servers and integrations:** pinned versions. An update needs approval and a fresh scan.
- Policy is per channel, per group, and per machine. It is audited and visible.

#### Safe rollout

1. Download to a staging directory with mode `0700`.
2. Verify the manifest signature and the artifact hash.
3. Scan the artifact with the local scanner.
4. Check the SBOM diff and the vulnerability report for the new version.
5. Install side by side. Keep the current version intact.
6. Run a pre-start self-check on the new binary.
7. Switch atomically. Restart the service with minimal downtime.
8. Run the health check: process alive, control channel connected, policy engine loaded, audit writable.
9. On failure, roll back to the previous version automatically and report.
10. After the soak period, delete the old version when the admin allows it.

Rollout controls:

- Canary group first. Wait for a soak period. Then widen by percentage.
- Maximum concurrent updates per group.
- Maintenance window with a time zone.
- Pause and resume, and a global freeze.
- Automatic rollout halt when the failure rate exceeds a threshold.
- Maximum one automatic attempt. A second failure needs a human.

#### Downgrade and rollback

- Downgrade is blocked by default. An admin can allow a signed rollback for a specific version.
- A rollback uses the same signature and hash checks.
- Keep the last two known-good versions for fast rollback.
- A failed update never leaves the service in a partial state.

#### Verification and reporting

- Report the running version, the manifest key ID, and the artifact hash on every heartbeat.
- The hub shows a fleet version map, drift, failed updates, and the rollout state.
- The software inventory records each update with the manifest, the signature, and the result.
- The doctor checks the update channel, the pinned key, the origin allowlist, and the last successful verification.

#### Offline and air-gapped mode

- Support a local update mirror with signed manifests and artifacts.
- Support a manual offline bundle: signed manifest, artifacts, SBOMs, and a checksum file.
- The same verification applies. There is no bypass for offline media.

### 7.19 Use-case neutrality and domain packs

The core does not assume software development, a ticketing system, or any vendor. It provides primitives that fit many kinds of work.

#### Core primitives

- Machines and fleets.
- Tasks, owners, and evidence.
- Conversations and artifacts.
- Policies, capabilities, and approvals.
- Secrets and leases.
- Connectors.
- Sandbox rules.
- Cost and budget.

These primitives are the same for a code change, an integration test, an EE bench run, a document review, a support reply, or a data pipeline.

#### Generic task types

| Type | Meaning | Required evidence |
|---|---|---|
| `investigate` | Find facts, reproduce an issue, collect diagnostics | Commands, logs, and a summary with sources |
| `change` | Modify a system, file, or record | Diff or before and after state, and a verification result |
| `verify` | Check a result against a spec or expectation | Test output, screenshot, or measurement |
| `collect` | Gather data, files, or measurements | Artifact with provenance |
| `review` | Assess quality, risk, or compliance | Findings with citations |
| `report` | Produce a summary or deliverable | Artifact and source list |
| `respond` | Draft or send a reply through a connector | Draft, approval record, and send receipt |

A task type is a template. A user can add custom types with their own evidence rules.

#### Domain packs

A domain pack is a signed data bundle with:

- Role templates and aliases.
- Task types and evidence rules.
- Workspace file templates.
- Prompt fragments and checklists.
- Connector presets, disabled by default.
- Sandbox profile preset.
- Example routines, disabled by default.

Packs shipped in v1:

- **Generic (default):** no domain assumptions. Roles, tasks, and artifacts only.
- **Software development:** adds repository roots, diff review, build and test routines, and optional GitHub or Azure DevOps presets.
- **IT operations:** adds service state checks, change windows, and log collection routines.
- **Electrical engineering and lab:** adds instrument and bench resources, measurement evidence, and calibration checks.
- **Security operations:** adds advisory feeds, triage, and evidence retention rules.
- **Support:** adds a ticket connector preset, reply drafting, and escalation rules.
- **Research and data:** adds source citation rules, dataset artifacts, and schema checks.

Rules:

- A pack is data, not code, except its connector plugins, which follow the plugin rules in §7.20.
- A pack cannot grant a capability by itself. It proposes a configuration; the user or admin approves it.
- A pack cannot change policy, approvals, or the security floor.
- Packs are versioned, signed, and pinned. Installing or updating one follows the verification pipeline in §7.11.
- A user can run more than one pack. A task declares its type, and the pack only supplies templates.
- The setup wizard asks "What kind of work will you do most?" and defaults to Generic. The answer only preselects a pack. Nothing is mandatory.
- The UI hides domain-specific fields unless a pack adds them. The core pages never mention branches, PRs, or tickets.

### 7.20 Plugins and MCP extensibility

Every extension is a declared plugin with a manifest, a signature, and a permission review. There is no in-process dynamic code loading.

#### Extension points

- **MCP server:** tools, resources, and prompts over stdio or Streamable HTTP.
- **Connector plugin:** external systems such as ticketing, source control, mail, SIEM, or a read-only database.
- **Secret provider plugin:** a source of secrets such as 1Password, Vault, or a cloud secret manager.
- **Role pack:** extra roles, prompts, and checklists.
- **Sandbox rule pack:** additional rules for a platform.
- **UI panel:** a declarative panel (form, table, chart, log view) defined by a schema and rendered by the hub. No arbitrary JavaScript.

#### Plugin manifest

- ID, name, version, publisher, and homepage.
- Kind and entry point.
- Declared capabilities and tools.
- Permissions: network hosts, file roots, secret names, artifact types.
- Sandbox requirements and egress needs.
- Signature, key ID, hash, and SBOM.

Rules:

- An undeclared capability is denied. The manifest is the allowlist.
- A plugin cannot request a broader permission at runtime. It fails and reports.
- A plugin update is a new manifest. It needs verification and, if permissions change, a fresh approval.
- Pinned versions only. No floating tags.
- Plugin packages are signed, scanned, and pinned. Install follows §7.11 and §7.18.
- A plugin runs out of process: a child process in a sandbox, or an HTTP service behind the hub egress proxy.
- No plugin gets the master key, provider keys, or raw secrets. It gets short-lived leases from the broker.
- MCP tool names are namespaced as `mcp__<server>__<tool>`. Connector actions are namespaced as `conn__<connector>__<action>`.
- MCP schema validation is strict. Unknown fields are rejected.
- A plugin can be enabled per user, per squad, and per machine.
- A plugin that stops responding is quarantined and its tools are removed from the tool list.
- The UI lists every tool a plugin provides and the permissions it holds, in plain language.
- Uninstalling a plugin removes its tools and revokes its leases. It does not delete artifacts it produced.

#### MCP support details

- Transports: stdio and Streamable HTTP.
- Methods: initialize, tools/list, tools/call, resources/list, resources/read, prompts/list, prompts/get.
- Timeouts per call. Maximum response size. Output truncation with a full artifact.
- A stdio server starts in a sandbox with no network by default and only the declared file roots.
- An HTTP server is reached only through the egress proxy with an allowlist.
- Server stderr is captured and logged with redaction.

#### Plugin supply chain

- Publish and verify a signature, a hash, and an SBOM.
- Review the declared permissions before install.
- Prefer first-party or verified publishers. Mark others as unverified.
- No silent updates. An update needs approval unless the admin enables automatic patch updates for a verified publisher.
- Keep the previous version for rollback.

### 7.21 Human-in-the-loop secret requests

Sometimes a task needs a password, token, or key. The agent asks the human for it. The model never sees the value, and the agent runtime never uses it for its own logic.

#### Flow

1. The agent determines that it needs a named secret and calls `request_secret` with:
   - Secret name or purpose.
   - Target machine and job ID.
   - Scope: `exec_env`, `file_fd`, or `connector`.
   - Duration, with a default of 5 minutes and a maximum of 60 minutes.
   - Reason, with the user's request quoted.
   - Whether the task can proceed without it.
2. The hub pauses the job and shows a secure prompt in the authenticated UI or desktop app.
3. The prompt shows the secret name, purpose, target machine, target process, requested duration, and the requesting bot and task. It never shows a previous value.
4. The user chooses:
   - Enter a new value.
   - Pick an existing secret reference from the broker by name.
   - Deny.
5. The value is typed into a dedicated secure field. It is sent once over TLS to the hub and stored encrypted. It is never placed in the chat transcript, the model context, the workspace, or a log.
6. The hub creates a lease bound to the user, the bot, the task, the job, the machine, and the purpose.
7. The hub encrypts the value to the agent's session key and sends it over the authenticated channel.
8. The agent receives the value into a protected buffer, injects it into the child process, and then zeroizes its copy.

#### Injection methods

Order of preference:

1. **File descriptor:** write the value to a memfd or anonymous file and pass the FD to the child. Set an environment variable such as `SECRET_DB_PASSWORD_FD=3`.
2. **Pipe:** write to an inherited pipe that the child reads once at startup.
3. **Temporary file:** write a `0600` file under a private directory, pass the path in an environment variable, then unlink it as soon as the child has read it. Delete it on job end as a fallback.

Rules:

- The agent never includes the value in a log, an audit event, a job output stream, an artifact, or a model prompt.
- The agent's tool layer does not expose the value to the planner. The tool result is only: "secret granted, lease <id>, injected as <env var or fd>, expires <time>".
- Stdout and stderr are scanned and redacted for the value and its encodings before streaming.
- The child process environment is sanitized to include only the requested secret and the declared job variables.
- The secret is never written to disk in plaintext outside the short-lived temp file case, and that file is unlinked immediately.
- A secret lease is single-use per job. A new job needs a new lease.
- An expired lease cannot be renewed silently. The agent must request again, and the user sees the request.
- Revoking a lease stops new use. A running job is reported, not silently killed, unless the user chooses to cancel it.
- Bulk requests are allowed, but each secret is shown separately with its own scope. Do not bundle unrelated secrets into one prompt.

#### What the user sees

- A modal with a title such as "Secrets needed for job 1f3a on beast".
- A list of requested secrets, each with a purpose, a scope, and a duration.
- A warning when a secret is requested for a job with network egress enabled, or for a machine marked untrusted.
- Buttons: allow once, allow for this task, deny, and cancel job.
- A short explanation of where the value goes and that it is never shown to the model.

#### Anti-pattern guards

- The chat input and the API are scanned for secret patterns. A suspected secret is blocked with a warning that tells the user to use the secret prompt.
- A model cannot request a secret to exfiltrate it. The egress policy still applies, and a request from a job with `net.egress=none` cannot enable network access.
- A bot cannot read another bot's lease. A connector cannot read a lease issued for an exec job.
- A secret typed in a workspace file, a task description, or a prompt is rejected by the workspace and prompt validators.
- An admin can require a second approval for secrets on production machines.
- The audit log records the request, the decision, the lease, the job, and the expiry. It never records the value.

#### Secret providers

The hub can resolve a secret from a provider instead of manual entry. The user sees only a reference.

- Provider kinds: `manual`, `1password`, `vault`, `aws_secrets_manager`, `azure_key_vault`, `gcp_secret_manager`, `local_file`, and `env`.
- A provider is a first-party plugin with a declared permission set and a signed manifest.
- The provider credential (for example a 1Password service account token) is stored encrypted in the hub. It is never sent to an agent and never shown in the UI after entry.
- The model sees a reference such as `secret://infra/Defender Admin/password`, never a value. The provider name is a configured record, and the path is parsed by that backend.
- The model cannot list a vault, search items, or read an unapproved item. It can only resolve a reference that the user approved or that matches an allowlist rule.
- Resolution is audited with the reference, the lease, the job, and the result. Never with the value.

#### 1Password provider

This is the first secret provider plugin. It supports two authentication modes.

| Mode | When to use | Credential |
|---|---|---|
| Service account (default) | Most deployments. No extra server. | 1Password service account token, scoped to the required vaults |
| Connect server (self-hosted) | The organization already runs 1Password Connect, or needs a private network path | Connect host URL plus an access token |

Setup, service account:

1. The admin creates a 1Password service account scoped to the required vaults.
2. The admin pastes the service account token into the secret provider setup form. It is stored encrypted with the master key.
3. The hub verifies the token with a read-only call, lists the vaults it can reach, and shows them.
4. The admin selects allowed vaults, and optionally allowed items. Everything else is denied.
5. The hub stores the provider configuration and the lease policy.

Setup, Connect server:

1. The admin enters the Connect host URL and access token.
2. The hub verifies the connection over TLS, checks the certificate, and lists the vaults the token can reach.
3. The admin selects allowed vaults and items.
4. The Connect token is stored encrypted. The URL must be on the connector host allowlist.

Both modes store a single provider record with `auth_mode`, an encrypted credential, and the vault allowlist. The user can switch modes without changing references.

Resolution:

- Reference format: `secret://<provider>/<vault>/<item>/<field>` with an optional section, for example `secret://onepassword/Infra/DB/password` or `secret://onepassword/Infra/DB/connection/host`, where `onepassword` is the configured provider record.
- The hub parses the reference strictly. It rejects a malformed reference, a vault outside the allowlist, and an item outside the allowlist.
- The hub resolves the value with the official 1Password SDK or a Connect server call. Do not shell out to the `op` CLI, because the value could appear in a process environment or a child process.
- The value is held in a locked buffer, injected, and zeroized. It is never cached by default.
- An optional cache has a maximum TTL of 60 seconds, encrypted memory only, and it is cleared on lease end.
- A failure returns a clear error: item not found, permission denied, rate limited, or vault not allowed. Do not retry blindly.
- A rate limit applies per provider and per item.

Flow with the agent:

1. The agent calls `request_secret` with the provider record and the reference.
2. The hub checks the allowlist, the user, the machine, the job, and the egress policy.
3. If the user pre-approved this reference for this task, the hub resolves it without a prompt. Otherwise it prompts.
4. The prompt shows the vault, the item title, the field, and the target process. It never shows the value.
5. The hub resolves the value and sends it to the injector, not to the agent runtime.
6. The injector writes the value into the child process FD or pipe and zeroizes it.
7. The agent receives only a handle: "secret granted from 1Password, lease <id>, injected as <env var or fd>, expires <time>".

Guards:

- A reference that points to a one-time password field is allowed, but the value is marked single-use and is not cached.
- A reference to a document or a file attachment is denied unless the user explicitly allows file secrets and the job scope is `file_fd`.
- The provider token cannot be used by a plugin or a bot directly. Only the secret provider runtime can call it.
- Rotating the service account token or Connect token is an admin action with step-up authentication. It is audited.
- Revoking the provider disables every reference from it and fails pending leases.

#### Injector component

The injector exists so the agent runtime never holds the plaintext.

- A small, separate process on each machine, started by the agent, with a one-way pipe to the job.
- It accepts only an injection request from the hub, authenticated and encrypted to its own session key.
- It validates the job ID, the lease, the expiry, and the target FD.
- It writes the value, closes the FD, and zeroizes its buffer.
- It never writes to a log, a file, or stdout.
- It has no network access and no filesystem access beyond its own pipe.
- If the injector is unavailable, the job is denied, not downgraded to a less safe path.

#### 7.21.1 What is built today

The flow above is built from the job's declaration to the child's process, with the owner
answering on the command line: `aerie-hub run --secret`, `Payload::SecretRequest`,
`Payload::SecretAnswer`, `Payload::SecretUsed` (protocol 2.2), the `secret_leases` row, and the
injection on standard input or through a 0600 file. §7.49.164 has the details and the gaps: no
interface prompt, no model tool, and no output redaction. All three of the plan's injection
orders are built — an inherited descriptor, a pipe, and a `0600` file — and the descriptor needs
no `unsafe` (§7.49.165).

### 7.22 Message queue, steering, stop, and multiple messages

A user can send more than one message while the agent is working. They can stop the work, steer it, or queue the next turn. The same behavior must work from the web UI, the desktop app, and the API.

#### Delivery modes

| Mode | Behavior |
|---|---|
| `queue` (default) | Start a new turn after the current turn finishes. |
| `steer` | Add the message to the active turn at the next safe point. The model sees it before its next decision. |
| `interrupt` | Stop the active turn now, cancel pending tool calls, then process the message as a new turn. |
| `pause` | Finish the current tool call, then wait for the user. Do not start a new model turn. |

Rules:

- The UI shows the mode next to the send button. Default is `queue`. `Enter` queues. `Ctrl+Enter` steers. `Esc` stops.
- A message sent with `steer` while no turn is active becomes a `queue` message.
- `interrupt` asks for confirmation when the active turn is in the middle of an `R2` or `R3` action or a file write.
- Precedence is `interrupt`, then `steer`, then `queue`.
- The user can coalesce several queued messages into one, or send them separately.
- The queue is ordered and visible. The user can edit or cancel a message until it is delivered.

#### Safe points

A steer or interrupt is applied only at a safe point:

- Between model turns.
- After a tool call finishes and its result is recorded.
- Before a job is dispatched.
- Before an approval request is created.

Never apply a steer in the middle of a file write, a signed approval grant, a secret injection, or a transfer commit.

#### Message lifecycle

States: `pending`, `delivering`, `delivered`, `superseded`, `cancelled`, `failed`.

- Every message has a client-generated `client_message_id` and a server `revision`.
- Duplicate delivery of the same `client_message_id` is ignored. This makes retries safe.
- Replace and cancel work only while the message is `pending`. Once delivered, the user sends a corrective steer instead.
- An in-flight steer that cannot be applied because the turn ended becomes a queued message.
- A failed delivery is visible and retryable. It is never silently dropped.
- Messages are persisted before delivery. After a crash, the hub re-delivers queued messages in order.
- The server is authoritative. Two clients on the same conversation see the same queue and revisions. Optimistic UI is reconciled by revision number.

#### Stop semantics

- `stop` cancels generation and pending tool calls. It sends `job.cancel` for jobs that are still starting. It does not kill a job that is already writing unless the user chooses "cancel job too".
- `stop and send` cancels, then delivers the new message as a new turn.
- Cancellation is recorded as a turn outcome, not as an error.
- A cancelled turn keeps its partial output and artifacts, marked as partial.
- Child workers and subagents are cancelled with the parent unless the user keeps them running.
- A long-running job that is still useful can be kept. The planner is told it was kept and can check it later.

#### Protocol

- `msg.send` with mode, client message ID, text, and attachments.
- `msg.ack` with revision and state.
- `msg.replace` and `msg.cancel` with the message ID and expected revision.
- `turn.stop` with a scope: `turn`, `turn_and_jobs`, or `everything`.
- `turn.status` with the current safe point, pending tool calls, and queue depth.

#### Limits

- Maximum queue depth per conversation, default 20.
- Maximum message size, same as a normal chat message.
- Rate limit per user and per conversation.
- Attachments are staged and verified like any artifact.

#### UI

- A composer with a mode selector and a hint line.
- A pending stack above the composer with edit, cancel, and "send now".
- A stop button that becomes "stop and send" when text is present.
- A turn timeline that shows steer messages in order, with a marker.
- A queue badge on the conversation list.
- Desktop notifications only for approvals and failures, not for every queue change.

#### Testing

- Steering is applied at a safe point and changes the next model decision.
- An interrupt during a file write waits for the write to finish or rolls it back.
- A duplicate `client_message_id` is ignored.
- Replace and cancel fail after delivery.
- Two clients see the same queue and revisions.
- A crash re-delivers queued messages in order.
- Cancellation does not corrupt files, approvals, or transfers.
- Queue depth and rate limits are enforced.
- A cancelled turn keeps partial output, marked partial.

### 7.23 Agent-initiated setting changes

An agent sometimes needs a setting it does not have. For example, it may need vision calls enabled to read a screenshot, or a longer job timeout, or a broader file root. It asks first, and the user sees the impact.

#### Flow

1. The agent calls `request_setting_change` with:
   - Setting key and requested value.
   - Scope: conversation, task, machine, or user.
   - Duration, if temporary.
   - Reason, with the task and the evidence that it is needed.
   - Fallback if denied.
2. The hub validates the setting against the catalog and the user's rights.
3. The hub shows a warning:
   - What changes, from what value to what value.
   - The scope and the expiry.
   - The cost or privacy impact, for example "vision calls send a redacted screenshot to the model provider and may increase cost".
   - What the agent will do if denied.
   - A revert button and the exact revert path.
4. The user allows once, allows for the task, or denies. A sensitive setting needs step-up authentication.
5. The hub applies the change, records the audit event, and tells the agent only "granted" or "denied".

#### Setting catalog

| Class | Examples | Who can change | Approval |
|---|---|---|---|
| `agent_requestable` | Vision calls on for one task, longer timeout, higher output limit, temporary extra file root, background latency class | User | One prompt with impact |
| `sensitive` | Egress allowlist entry, sandbox rule loosen, screenshot retention change, model budget increase, audio or video capture | User | Step-up authentication |
| `admin_only` | Security floor, audit, approval requirements, provider keys, machine enrollment, plugin permissions | Admin | Step-up, R3, audit |
| `never` | Disabling audit, disabling the agent, exporting the master key, bypassing approvals | Nobody | Refused |

Rules:

- The agent cannot set a value outside the catalog. Unknown keys are refused.
- The agent cannot widen a scope beyond its own. A worker cannot change a global setting.
- A change is temporary by default. The default expiry is the end of the task.
- Every change is versioned and revertible in one click.
- A change that would raise cost above the user's budget cap is refused and the user sees why.
- A change cannot lower the security floor. It is refused before the prompt.
- A denied request is final for that task unless the user changes their mind.
- The request and decision are audited with the reason and the scope. Setting values are recorded, never secrets.
- A setting change never grants a capability that the user has not granted. It only adjusts a value inside an existing grant.

#### UI

- A warning card in the conversation, not a silent toggle.
- A diff of the before and after value.
- Impact badges: cost, privacy, security, and permanence.
- Buttons: allow once, allow for this task, deny, and open settings.
- An indicator in the top bar when a temporary setting is active, with a revert control.

### 7.24 Audio, video, clipboard, and input events

These are optional, off by default, and always explicit. They exist for real work: recording a demo, testing audio, reading a code snippet from the clipboard, or reproducing a UI bug.

| Capability | Use case | Default | Consent model |
|---|---|---|---|
| `ui.audio_capture` | Verify audio playback, capture a voice note, test a call flow | off | Per capture, max 10 minutes, visible recording indicator |
| `ui.video_capture` | Record a screen flow or a camera clip for evidence | off | Per capture, max 10 minutes, visible recording indicator |
| `ui.clipboard_read` | Paste a code snippet, a URL, or a log line | off | Per read, or pre-approve for one task |
| `ui.clipboard_write` | Put a result on the clipboard for the user | off | Per write |
| `ui.input_events` | Drive or observe an app for automation and test reproduction | off | Per session, app-scoped, never global |

Rules:

- No background capture. A capture starts only from an explicit user action or an approved request, and it stops on expiry, on idle, or on a stop button.
- A visible indicator is always shown: tray icon, menu bar item, or a recording pill. The model cannot hide it.
- Audio and video require a consent confirmation. The user confirms they have consent from any other person recorded. The UI shows a short legal note about local recording laws.
- Audio is captured only from the selected input device. There is no always-on microphone. The camera is never started implicitly.
- Video and audio files are encrypted at rest, have a 7-day default retention, and can be deleted immediately.
- A transcript is generated locally when possible. Transcripts are redacted and stored as sensitive by default.
- Clipboard content is untrusted. The hub scans it for secrets and quarantines a match using the §7.12 sensitivity flow.
- Clipboard read returns to the agent only the content it asked for. No clipboard history is kept. No polling.
- Input events are app-scoped and collected through accessibility APIs. Do not record raw keystrokes globally. Password fields are masked by the OS and are never captured.
- Input events are summarized for the model, for example "clicked Save, typed 12 characters in Name". Raw event streams stay as a local artifact.
- A capture is refused when the screen is locked, the desktop is secure, or the target app is on the sensitive denylist.
- The same quarantine choices as screenshots apply: delete now, delete at end, or retain with a reason.
- Audio and video capture is `R2`. Clipboard read and write are `R2` for secrets, `R1` otherwise. Input sessions are `R2`.
- An admin can disable these capabilities for a machine group. The user cannot override an admin deny.
- Regulatory mode can disable audio and video entirely for a deployment. This is a policy flag, not a prompt.

### 7.25 Direct LAN connections with mutual TLS

Tailscale is convenient but not required. A hub and its agents can connect directly on the same network. The connection is always encrypted and mutually authenticated.

#### Network profiles

Each machine has one or more endpoints and a preference order:

- `tailscale`: the tailnet DNS name.
- `direct`: a LAN address and port, for example `10.10.4.20:8788`.
- `local`: loopback for a hub and agent on the same host.

Rules:

- A machine profile sets the order, for example `tailscale` then `direct`.
- The agent tries endpoints in order with a short connect timeout. It keeps the working endpoint until a health check fails.
- The agent does not flap between endpoints. It backs off and only re-evaluates after a failure or a configuration change.
- A user can force one endpoint for a machine. The UI shows which transport is active for every machine.
- Transport is not authorization. Policy, capabilities, and approvals are identical on every transport.

#### Mutual TLS

Direct mode requires mutual TLS on every connection.

- The hub generates a private CA at install, or uses an admin-supplied CA. The CA key is encrypted with the master key and never leaves the hub.
- The hub gets a server certificate with a SAN for its LAN address, its DNS name, and its tailnet name.
- Each agent gets a client certificate at enrollment, bound to the machine ID. Certificates are valid for 30 days, renewable for 90 days at a time, and renew automatically over the authenticated channel.
- A machine that is offline past expiry must still recover. Renewal therefore accepts one specific case: a caller whose client certificate has expired, if it signs the renewal request with the machine secret key and the secret is not revoked.
  - The hub verifies the signature, the machine ID, the nonce, and the request age. It issues a certificate valid for 7 days and writes an audit row with the reason `expired_certificate_recovery`.
  - The 7-day certificate renews normally on the next connection, so the short window does not repeat.
  - A revoked machine, an unknown machine, or a bad signature is refused. There is no other path in.
  - Three recovery attempts inside 24 hours for one machine raise an alert and stop further attempts until the owner clears it.
  - Without this, a laptop that sits in a drawer for a month is locked out for good, because the only renewal path is the channel that needs the certificate.
- The agent verifies the hub certificate against the pinned CA and checks the expected SAN. Hostname verification is on.
- The hub verifies the agent client certificate against the CA and maps it to a machine ID. It still requires the machine secret. Certificate and secret are both required.
- Revoking a machine revokes its certificate and its secret.
- The CA and certificate fingerprints are shown at enrollment and in the machine detail page.
- TLS 1.3 only. No renegotiation. No weak ciphers. No session tickets.
- A certificate error is fatal. There is no prompt to continue and no plaintext fallback.

#### First connection and trust bootstrap

The agent learns the hub CA during enrollment:

1. The installer shows the hub URL, the CA fingerprint, and the server certificate fingerprint.
2. The user compares the fingerprint with the value shown on the hub console.
3. The agent stores the CA and pins it. Later connections require a matching chain.
4. A CA rotation is signed by the old CA key and needs admin approval. Agents accept a rotation only when it is signed by the pinned key.

If the user skips the fingerprint check, the installer says so and records the weaker bootstrap in the audit log.

#### Discovery

- Discovery is optional and is never trusted.
- mDNS can advertise `_aerie._tcp` with a TXT record containing the hub hostname and certificate fingerprint. This helps on a flat LAN.
- The agent treats mDNS as a hint only. It still verifies the certificate chain and pin.
- A user can add an endpoint manually. A hub can publish a signed endpoint list that agents fetch after a successful authenticated connection.

#### Hub listener hardening

- Bind one explicit interface or address, never `0.0.0.0`, unless the admin sets `allow_all_interfaces` with an explicit warning.
- One port for mTLS, default `8788`. A separate loopback port for local admin access.
- Subnet allowlist. A connection from an address outside the list is refused before the TLS handshake completes.
- Per-IP connection limits, handshake rate limits, and a global connection cap.
- No HTTP listener in direct mode. No redirect service. No plaintext health endpoint on the LAN.
- Optional client certificate OCSP or CRL check when an admin supplies one.
- The hub logs the peer address, the certificate serial, the machine ID, and the result. It never logs the TLS keys.

#### Firewall and exposure checks

- The installer prints the exact firewall rule for each OS and offers to apply it.
  - Linux: nftables or firewalld, allow only the hub port from the subnet.
  - Windows: a scoped inbound rule for the private profile.
  - macOS: the application firewall entry.
  - FreeBSD: pf rule.
- The doctor checks that the LAN address is private, that no other port is open, and that no plaintext listener exists.
- The doctor warns when the hub address is on a public network or a guest network.

#### Direct transfers between machines

- Version 1 keeps file transfer hub-mediated, so the signature and receipt rules in §7.17 apply unchanged.
- A later option can allow a direct agent-to-agent transfer over mTLS. It reuses the signed manifest, per-chunk hashes, nonce, and receipt. The receiver still verifies the sender signature and the transfer trust pair.
- A direct transfer never bypasses policy, egress rules, or the transfer ledger.

### 7.26 Agent-to-agent messaging and human relay

Agents can talk to each other, to their supervisor, and to the human. The human can relay a message through a supervisor without losing authorship or control.

#### Message envelope

Every message has:

- `message_id`: client-generated, unique, used for idempotency.
- `thread_id`: the conversation thread.
- `from` and `to`: a bot, a squad, a role, a machine, or the human.
- `kind`: `request`, `response`, `inform`, `handoff`, `relay`, `escalation`.
- `priority`: `low`, `normal`, `high`, `blocking`.
- `reply_to` and `correlation_id`.
- `origin`: `human`, `bot`, `system`, `trigger`. Immutable and set by the hub.
- `deadline` and `ttl`.
- `visibility`: `private`, `squad`, `human_visible`.
- Attachment references, never inline blobs.
- Body, with a size limit and a secret scan.

#### Routing and hierarchy

- **Direct:** one bot to one bot, when both are in the same squad or a grant exists.
- **Broadcast:** one bot to a role in its squad, for example all reviewers.
- **Group:** one bot to a named group in the squad.
- **Supervisor-mediated:** a child sends to the supervisor, which routes to the target. This is the default across roles.
- **Human relay:** the human sends to the supervisor, which forwards to a bot and returns the reply.

Rules:

- A bot can message only inside its squad unless a cross-squad grant exists.
- A bot cannot message a machine directly. Machine work goes through a job.
- A child cannot message the human directly unless the squad policy allows escalation. Escalations are marked and capped.
- The supervisor cannot grant capability, approve, or masquerade as the human.
- Max hops per thread, default 6. Max messages per thread per hour. Max inbox depth per bot. Exceeding a limit stops routing and alerts the human.
- Loop detection uses the message graph plus a dedupe window.
- Delivery is at least once with idempotent message IDs, so a retry never duplicates an action.
- A message that arrives while the target is paused, out of budget, or at its WIP limit stays queued and is visible.
- A message never carries a secret. A bot that needs a secret uses the secret request flow in §7.21.

#### Human relay and authorship

- A relayed human message keeps the exact original text. The hub marks `origin=human` and signs the marker.
- A bot cannot set `origin=human`. A bot that claims to be the human in its body text is flagged in the UI and in the audit log.
- The supervisor can summarize a human message but must send the original text as an attachment to the relay.
- A human can open any thread in their squad and see every message, with the origin badge.
- A human can steer a relayed thread: the steer applies to the target bot's next safe point.
- A human can stop a thread tree, which cancels child tasks and queued messages.

#### Threads, visibility, and retention

- Each thread has a transcript with every message, delivery state, and the resulting actions.
- A human can set a thread to `private` for a single bot pair.
- Cross-squad threads need an explicit grant and are visible to both squad owners.
- Retention defaults to 90 days for messages and 1 year for escalated decisions.
- A bot's private memory is not a message channel. Shared facts go through the workspace or a message.

#### UI

- An inbox per bot, with unread counts and a priority marker.
- A thread view with an origin badge, delivery state, and linked jobs.
- A relay composer for the human: pick the supervisor, pick the target, write the message.
- A squad graph that shows who is talking to whom and highlights stalled threads.
- Escalations appear in the human inbox as a small, dismissible list.

### 7.27 Scheduling and event triggers

**Status: partial.** An interval and cron scheduler is built: `schedules` (migration 0029),
the tick in the serving process, `aerie-hub schedule add|list|pause|resume|run|remove`,
and `docs/operations/schedules.md`. A schedule creates a task and dispatches it
through the same gate as the command line, so it never approves anything. Built:
`every`, a named machine or any active machine, pause and resume, run now, one run
at a time (an overlapping window is skipped), missed windows skipped rather than
caught up, and audit rows `schedule.created|paused|resumed|run_now|removed|fired|
refused|skipped`. A cron rule is five fields evaluated in an IANA time zone
(`crates/hub/src/cron.rs`, chrono-tz), with the daylight-saving rules stated and
tested in both directions: a time the clock skips does not fire, and a time it
repeats fires once. `schedule next` previews the next runs in the schedule's zone, and
an expression that can never fire is refused when the schedule is added. A schedule
carries a container request (`schedule add --container`),
so the two features compose: a run in an image on a machine, fired by the hub with no
client. A window (`--window 09:00-17:00` in the schedule's zone) and a day list
(`--days mon-fri`) skip a candidate the rule produced but the wall clock refuses, and
`--jitter` delays a run by a stable amount inside a 900-second ceiling, applied after
the window check. A rule and a window that never agree is refused at add time.

`--max-runs` pauses a schedule after that many firings and records
`schedule.completed`; a refused run does not count. The state is `paused` rather than
the `completed` the design names, because the state set has no such value and a pause
is what an operator already reads.

`--missed-run skip` drops a window that passed while no tick ran and records how late
it was; `run_once` (the default) fires it when the hub is back. The grace is one
minute.

A schedule that fails three runs in a row pauses itself and records
`schedule.paused_after_failures`; the count is kept per schedule and the same task
counts once, and a `done` run clears it.

The scheduler holds a lease (`crates/store/src/leases.rs`, migration 0037) for three
seconds and renews it every tick, so a second hub on one store follows instead of
double-firing, and takes over when the first stops.

**Inbound webhooks are built.** `triggers` and `trigger_events` (migration 0038),
`crates/store/src/triggers.rs`, `crates/hub/src/hooks.rs`, the `/hooks/<name>` route in
the API listener, and `aerie-hub trigger add|list|secret|enable|remove`.

The secret is derived from the master key and the trigger identifier and is never
stored, so a database copy cannot sign a request. A request carries a timestamp within
300 seconds, an HMAC-SHA256 of `<timestamp>.<body>` in constant-time comparison, and an
optional event identifier that a replay table refuses inside the window. The body is a
signal: it never reaches the command, the machine, or the directory. The request then
queues work through the admin channel, so it inherits the fleet hold, the machine
state, the policy engine, and the approval rule — and a trigger can never approve, so
unattended work must be R0 or R1. Every attempt writes `trigger.fired` or
`trigger.refused`.

A rotation keeps the URL: the derivation covers `<identifier>:<version>`, so
`trigger rotate` retires the old secret at once and the identifier does not move. Each
trigger allows 60 accepted events a rolling minute by default, counted from the replay
table so the limit survives a restart and is shared by every process, and checked after
the signature so an unsigned request cannot spend the budget.

A body is validated before it is used: `--require-key` refuses a body that is not a JSON
object or lacks a key (`422`), and `--filter path=value` acts only on a match, answering
`202` with `{"status":"filtered"}` and writing `trigger.filtered`. The path is a dotted
key path, not JMESPath: no expression language evaluates untrusted input here.

**An API ping is built**: `POST /ping/<name>` with an `Authorization: Bearer` key
starts the same trigger. The key is the credential, so a ping carries no timestamp and
no signature — it is weaker than a webhook and documented as such. It shares the
throttle, the body checks, the gate, and the audit rows, writes `trigger.pinged` with
the key identifier, and obeys the key's own rate limit.

**Machine events are built.** `triggers.on_event` (migration 0041) holds
`machine.online` or `machine.offline`; the session fires it when it opens and when it
closes (`crates/hub/src/transport.rs::start_event`), in a task of its own so a slow
trigger cannot hold a session. Such a trigger has no URL and no secret, runs on its
named machine or the first active one — because the machine the event is about has
arrived or gone — and coalesces per machine and event inside 60 seconds, so a flapping
machine is not a storm. Rows: `trigger.event`, then `trigger.fired` or `trigger.refused`.
The gate applies as everywhere: an event that needs an approval is refused.

**Connector polls are built.** `triggers.poll_*` (migration 0042),
`crates/hub/src/poll.rs` (a `GET` under a size cap and a timeout, `https` only except
loopback, no redirects), and `trigger add --poll-url --poll-every --poll-cursor`, polled
on the scheduler tick under the same lease. The cursor is the event's identity: a cursor
that did not move is not an event, so the endpoint may answer the same document every
poll, and the stored cursor is where a restart resumes. Rows `trigger.polled` and
`trigger.poll_failed`, and a failed poll waits its interval.

A trigger the hub drives — an event or a poll — has no URL and no secret, and the
request routes refuse it, so a caller cannot start work that was meant to follow the
fleet.

A connector credential is sealed with the store's data key (`trigger credential <name>
<header> --stdin`, migration 0043), sent on every poll, and never printed, audited, or
placed in a job. A credential that cannot be opened records `trigger.poll_failed` and
the poll is not sent.

Not built: a credential that refreshes itself, a connector response schema, event
sources beyond online and offline, and a rate limit shaped by anything but a rolling
minute.

`scripts/fuzz.sh envelope 120` ran 3,687,730 executions with no crash on 2026-10-28, with
nightly and `cargo-fuzz` installed on the development host. That is one run and not a
campaign, and the phase table says so.
The table is narrower than the schema below: it holds no project, target kind,
timezone, window, jitter, `max_runs`, `missed_run`, `overlap`, priority, budget, or
latency class. Those columns arrive with the features that read them.

Agents and users can schedule work once, at a time, on an interval, or on a cron rule. Work can also start from an external ping or an internal event.

#### Schedule definition

- `name` and description.
- Target: a bot, a squad, a machine, or a job template.
- Prompt or job payload, with typed parameters.
- Time specification:
  - `at` for one time only.
  - `every` for a fixed interval.
  - `cron` with a five-field expression and an IANA time zone.
  - Optional `start_at` and `end_at`.
  - Optional `window` for allowed hours and days.
  - Optional `jitter` up to 15 minutes.
  - `max_runs`.
- Policies:
  - `missed_run`: `skip` (default), `run_once`, or `fail`.
  - `overlap`: `skip`, `queue`, or `cancel_previous` (default `skip`).
  - `priority` and `deadline`.
  - `budget_cap_usd` and `latency_class`.
- State: `active`, `paused`, `completed`, `failed`.
- A schedule never bypasses approval. `R2` and `R3` actions still need a per-action human approval at run time. A user can pre-approve a specific action template for a schedule, but the grant is still bound to the exact action and expires.

#### Scheduler behavior

- The scheduler is durable. Runs survive a restart.
- Only one scheduler instance is active. A lease prevents double dispatch. Other instances take over if the lease expires.
- Time uses UTC internally and the IANA zone for display and cron evaluation. Daylight saving transitions are handled by the cron library, with tests for both directions.
- Clock skew is detected. A large correction does not trigger a burst of missed runs.
- The scheduler increments `next_run_at` before dispatch, so a crash does not duplicate a run.
- A run record stores the planned time, the actual time, the trigger, the outcome, tokens, cost, and actions.
- A run dispatches to the job queue or the agent inbox. It never executes work in the scheduler process.
- `run now`, `pause`, `resume`, `edit`, and `cancel` are audited.
- The UI previews the next ten run times before saving, and warns when a cron expression fires more often than the budget allows.
- A failure or a missed run notifies the owner once, not on every tick.
- A schedule that fails three times in a row pauses itself.

#### Event and ping triggers

Trigger sources:

- **Inbound webhook.** A unique URL per trigger with an HMAC-SHA256 signature and a timestamp.
- **API ping.** A scoped API key calls a trigger endpoint.
- **Machine events.** Machine online or offline, job finished, job failed, file changed in an allowed root, process exit, threshold breach from metrics.
- **Schedule.** Another schedule or routine can fire a trigger.
- **Connector events.** A poll with a cursor, for example a new ticket or a new commit.
- **MCP events.** A resource change or a server event, when the server supports it.

Trigger security:

- Each trigger has an ID, a secret, an enabled state, and an owner.
- Verify the HMAC, the timestamp, and the body size before parsing.
- Reject a timestamp older than 5 minutes to stop replay.
- Keep a replay cache of accepted event IDs for the window.
- Optional source IP allowlist. Never put credentials in the URL path. The secret is used for signing, not as a bearer token.
- Rotate the secret with step-up authentication. Rotation invalidates old signatures.
- A trigger can only start a task or job template. It cannot change policy, approve, or grant capability.
- A trigger payload is untrusted input. Validate it against a schema and label it as data in the prompt.

Filtering and protection:

- A filter expression (JMESPath or JSONPath) must match before the action runs.
- A dedupe key coalesces repeated events.
- A debounce window coalesces bursts.
- Rate limits per trigger and per source.
- Max queue depth and a drop policy with an alert.
- An event storm is capped, reported in the security center, and never silently lost.

#### UI

- Schedule page: list, next runs, last result, owner, budget, pause and resume, run now.
- Schedule editor with a cron helper and a next-run preview.
- Trigger page: source type, endpoint, secret rotation, signature test tool, filter, dedupe, and rate limits.
- A "simulate" button sends a signed test event with no side effects.
- The event log shows received, filtered, deduped, dispatched, and failed events.

### 7.28 Workspace self-management and context hygiene

The agent must know how much space and context it has. It cleans up only with permission, and it never touches the current task unless there is no alternative.

#### Workspace report

Optional, cheap, and always available:

- `workspace_report` returns:
  - Hub storage per category: conversations, job output, artifacts, screenshots and media, workspaces, logs, backups, trash, caches.
  - Machine scratch per category: agent temp, job temp, build caches, worktrees, downloaded packages, container layers.
  - Free space and inodes per filesystem that the agent uses.
  - Per-task and per-squad usage.
  - Retention policy in effect and the next scheduled cleanup.

Thresholds, configurable per machine and per user:

- `notice` at 80 percent used or below 20 GB free.
- `warn` at 90 percent used or below 5 GB free.
- `critical` at 95 percent used or below 1 GB free.
- Also evaluate before a job that declares a space requirement, and before a large transfer.

The agent evaluates thresholds on a timer and before large work. It sends one consolidated notice, not a stream of alerts. A cooldown of 30 minutes prevents spam.

#### Cleanup proposal

When space is short, the agent calls `propose_cleanup`. The hub shows a card with a dry-run plan:

- Each category: item count, total size, oldest and newest, and whether it is safe.
- The exact list or a paged preview of what would be deleted.
- The estimated reclaimed space.
- The risk note for anything that is not trivially safe.
- The protected list, so the user sees what is never included.

The user chooses:

- **Allow once** to run the plan.
- **Allow by category** for this machine or user, with a scope and an optional expiry.
- **Deny.**
- **Open storage settings.**

Rules:

- No deletion without a user decision. A `critical` threshold does not grant permission. It raises urgency and blocks new large jobs if the user does not act.
- The agent can always propose. It cannot execute without an approval.
- A cleanup is `R1` for agent-owned scratch and caches, and `R2` for hub artifacts, job output, media, and backups.
- Protected items are never deleted automatically:
  - Audit log, security events, approvals, and secrets.
  - The current task's inputs, outputs, artifacts, screenshots, and evidence.
  - Pinned artifacts and anything with a legal hold.
  - Another user's or another squad's data.
  - Customer configurations, VM snapshots, and lab baselines.
  - Backups younger than the retention policy.
- "Current task" protection is exact: the agent computes the set of live references for the active task and excludes them. It also excludes anything referenced by a pending job or a queued message.
- If space is truly exhausted, the only automatic action is to stop new work and report. The agent never deletes live task data as a last resort.
- Deleted items go to a trash area first, default 7 days, with a restore button. Trash itself is excluded from the free-space estimate until it expires.
- Cleanup runs are audited with the plan, the list, the approver, and the reclaimed bytes.
- A cleanup cannot cross the machine boundary. Hub cleanup and machine cleanup are separate approvals.
- Machine scratch outside the agent's own roots is `R2` and shows the exact paths.

#### Context hygiene

The agent also manages its context window.

- The hub tracks context usage per turn and shows a small meter in the composer.
- At 70 percent, the agent may suggest compaction. At 90 percent, it must compact or fail closed with a clear error.
- The agent can call `compact_context` with a focus hint, for example "keep the schema decisions and open tasks".
- Compaction:
  - Summarizes older turns and tool output.
  - Keeps decisions, open tasks, file paths, hashes, approvals, and unresolved questions verbatim or as structured facts.
  - Keeps full tool output on disk and replaces it with a reference and a summary.
  - Records the compaction event, the focus hint, and the token delta.
  - Never drops an approval record, a secret lease, or an audit entry.
- A user can force compaction from the composer, and can review the summary.
- The agent can suggest a new conversation for an unrelated task, with a handoff summary. It cannot start a new conversation silently.
- Context compaction never changes policy, approvals, or capability.

#### Self-diagnosis

- `workspace_report` includes a short health summary: disk, context, failed cleanups, and retention drift.
- The agent includes the health summary in its periodic squad report when something is wrong.
- The doctor checks retention jobs, trash age, and free space.
- A repeated cleanup failure pauses automatic proposals and alerts the user.

### 7.29 Linux desktop containers and user takeover

Some tasks need a real graphical desktop: a browser, a GUI installer, a test target, or a tool with no CLI. The agent can start a Linux desktop container, work in it headless, install what it needs, and hand control to the user when it is stuck.

#### Container model

- The agent starts a Linux desktop container on a host with a container runtime. It uses rootless Podman or rootless Docker. If neither is available, the feature is reported as unsupported.
- The container image is pinned by digest, signed, and verified with the rules in §7.11 and §7.18. There is no floating tag.
- The image includes a minimal desktop, a window manager, a browser when needed, and a remote-display server.
- It starts headless: a virtual display (Xvfb or a headless Wayland compositor) with no listening port on the host. The display is reachable only through the agent and the hub relay.
- Network default is `--network=none`. This matters more than it looks: a rootless runtime uses slirp4netns or pasta, and those stacks publish the host loopback as a gateway alias inside the container, commonly `10.0.2.2` or `172.17.0.1`. A container with a default network can therefore reach the hub, the agent, or any local-only service on the host, which defeats `egress_mode = none`.
  - With `none`, the container has only its own loopback. The image health check must not need the network.
  - When egress is granted, the container gets a dedicated network with the hub alias and the host aliases dropped by an in-container `nftables` rule set, in addition to the slirp or pasta options. Two controls, because the alias address differs per runtime version.
  - The agent probes the result: it dials the known alias addresses, the host subnet, and the hub port from inside the container and requires a refusal for each. A reachable alias marks the container `degraded` and blocks the job.
  - The doctor prints the network mode, the alias addresses tried, and the probe result.
- The agent operates the desktop through screenshots plus input automation in the container. Screen capture follows §7.12.

#### Image and look-and-feel

Use a lightweight Ubuntu LTS base so the container starts fast and stays small.

Image variants:

| Variant | Base | Desktop | Approx size | Default resources |
|---|---|---|---|---|
| `lite` | Ubuntu LTS minimal | IceWM or Openbox, a terminal, a screenshot tool | about 350 MB | 1 vCPU, 1 GB RAM, 8 GB disk |
| `standard` (default) | Ubuntu LTS minimal | Xfce with a familiar panel layout | about 700 MB | 2 vCPU, 2 GB RAM, 10 GB disk |
| `browser` | Ubuntu LTS minimal | Xfce plus Chromium or Firefox | about 1.1 GB | 2 vCPU, 3 GB RAM, 12 GB disk |
| `full` | Ubuntu LTS minimal | Xfce plus office, image, and PDF tools | about 1.8 GB | 2 vCPU, 4 GB RAM, 20 GB disk |

All variants include: a terminal, a file manager, a screenshot tool, a clipboard manager, a browser when declared, and a remote display server.

Look-and-feel profiles:

- `match-host` (default): the agent detects the host OS and desktop, and picks the closest profile.
  - Windows host: `windows-like`, a bottom taskbar with a centered start area, a light or dark accent theme, and a familiar file manager layout.
  - macOS host: `macos-like`, a top menu bar, a bottom dock, and a light or dark theme.
  - Linux host: match the detected desktop (GNOME, KDE, Xfce, or Cinnamon) or use `ubuntu-default`.
- Explicit profiles: `windows-like`, `macos-like`, `gnome-like`, `kde-like`, `ubuntu-default`, `minimal`.
- The user can set a profile per user, per machine, or per container. The container dialog shows a preview screenshot.
- The profile controls theme, icons, wallpaper, font, panel or dock layout, window decorations, and the default file manager. It does not change security or behavior.

Rules:

- Use only open-source themes, icon sets, and wallpapers with a compatible license. Do not ship Microsoft or Apple assets, logos, or trademarked wallpapers. "Similar" means a familiar layout and color scheme, not a copy.
- Record the theme and icon licenses in the image SBOM.
- Match the host keyboard layout, time zone, locale, and DPI scale by default. The user can override them.
- Provide font size and high-contrast accessibility options.
- The image is built reproducibly, pinned by digest, signed, and scanned. Themes are installed from verified packages or baked in at build time.
- Keep the size budget. A variant that exceeds its budget fails the build.
- Startup target: under 5 seconds to a usable desktop on a warm image cache.

#### Isolation

- Rootless runtime. No `--privileged`. No host network. No host PID or IPC namespace. No container runtime socket inside the container.
- Read-only base with a writable overlay for the session. Nothing persists after destroy unless the user exports it.
- Only declared mounts. Default is none. A project directory can be mounted read-write with `R2` approval and an exact path.
- Seccomp and AppArmor or SELinux profile. No new privileges. Device access denied except the virtual display and audio when explicitly enabled.
- CPU, memory, disk, and process limits. Disk quota per container.
- Egress: `none` by default. A scoped allowlist with `R2` approval for distro repositories or a target site. DNS blocked in `none` mode.
- The container cannot reach the LAN or the host. Only the agent control channel works.
- The image and the installed packages are verified. Software installs inside the container use the same pipeline, with the container as the sandbox.

#### Lifecycle

1. The agent proposes a desktop container with the image, purpose, resources, egress, and lifetime.
2. The user approves. The first approval can be remembered per machine or per task class.
3. The agent creates the container, starts the display, and begins work headless.
4. The container has a default lifetime of 2 hours and an idle timeout of 15 minutes. Both are configurable.
5. The agent can install packages, run tools, and take screenshots inside it.
6. The container is destroyed at the end of the task, on expiry, or on user request. The user can export artifacts first.
7. A snapshot or export is a signed artifact, and it follows §7.17.

#### User takeover

When the agent cannot finish alone, it calls `request_takeover` with the reason and what it needs.

1. The hub notifies the user. The request shows the container, the task, the reason, and a live screenshot.
2. The user opens the desktop view in the web UI or the desktop app. The display streams through the hub relay over TLS. No port is exposed.
3. The session uses a short-lived ticket. The stream is end to end between the container and the user, relayed by the hub, and it is never recorded by default.
4. Control is exclusive. When the user takes control, the agent stops input automation and shows a "User in control" banner. The agent can still observe if the user allows it, and it does not act.
5. The agent's queued actions are paused. A message sent to the agent during takeover is queued, not executed.
6. The user does something, then presses **Hand back control**. A short handoff note is optional.
7. The agent resumes with a fresh screenshot and the handoff note. It confirms the new state before acting.
8. A takeover ends on handback, on idle timeout (default 10 minutes with no user input), on stop, or on container expiry.

Rules:

- One controller at a time. A second user gets a read-only view or waits.
- The agent cannot reclaim control while the user is active. It must request or wait for a handback.
- Clipboard sharing is off by default. If enabled, it goes through the secret scanner and the §7.12 sensitivity flow.
- Audio is off by default. It needs explicit consent and the §7.24 rules.
- File transfer between the user and the container uses the signed transfer flow.
- The UI shows the control state, the session start time, and the remaining lifetime.
- The control state changes and the handoff notes are audited. Keystrokes are not recorded.
- A container can be marked `sensitive` so that takeover requires step-up authentication.
- An admin can disable takeover for a machine group. An admin can disable containers entirely.

#### When the host is not Linux

- Linux hosts: rootless container runtime.
- Windows and macOS: a Linux container runtime such as WSL2, Docker Desktop, or Colima, when installed and permitted. Otherwise the feature is unsupported.
- FreeBSD: a jail or bhyve option, or a remote Linux host. Otherwise unsupported.
- The UI always reports the available runtime and the isolation level.

#### UI

- A "Desktop" tab in the inspector when a container exists.
- A live thumbnail, then a full view on takeover.
- A control banner: "Agent working", "User in control", "Handing back".
- Buttons: open view, take control, hand back, stop container, export, destroy.
- Lifetime and idle countdown.
- A container list with image, purpose, resources, and state.

### 7.30 Cross-machine resource discovery and brokered access

A task on machine A sometimes needs something only machine B can reach: a database, a network segment, a printer, a serial device, a GPU, a licensed application, or a dataset. The agent can look for a machine with that access and use it through the multi-machine model.

#### Resource catalog

A resource is a named thing a machine can reach. Examples:

- Network: a subnet, a host, a service endpoint, a VPN-only system.
- Data: a share, a bucket, a database, a dataset, a log store.
- Hardware: a GPU, a serial port, a USB instrument, a printer, a PLC, a camera.
- Software: a licensed application, an OS-specific toolchain, an installed simulator.
- Environment: an air-gapped lab, a build farm, a specific OS version.

Each resource has:

- ID, name, kind, and owner.
- A description and labels.
- The access protocol and port, when relevant.
- Sensitivity level.
- ACL: users, groups, squads, and machines.
- Verification status: `declared`, `probed`, or `verified`.
- A deny list that always wins.

A machine claims its resources in one of three ways:

- Declared by the user or admin.
- Detected by the agent inventory: mounted shares, network interfaces and routes, devices, GPUs, installed software, and allowlisted reachability probes.
- Verified by a successful controlled probe or a signed evidence record from a prior use.

A claim is not a permission. Access always needs a grant.

#### Discovery

The planner calls `find_resource` with a query:

- Kind and labels.
- Protocol or port.
- Required OS, software, or hardware.
- Sensitivity ceiling.
- Latency or proximity preference.

The hub returns matching machines with:

- Resource ID, machine, owner, and status.
- Verification status and last verified time.
- Online state and current load.
- Whether the requesting user already has a grant.
- The access modes available.
- An estimated cost and latency.

Rules:

- A `declared` resource can be suggested but not used without an explicit grant.
- An offline machine is excluded unless the user asks to queue the work.
- A resource outside the user's ACL is never shown in detail. It may appear only as "no access".

#### Access modes

Preferred order:

1. **Remote execution.** Run the step on the machine that owns the access. This keeps credentials and data local. It is the default.
2. **Subtask delegation.** Ask the owning machine's agent to perform a typed subtask and return a result.
3. **Signed transfer.** Move a file to or from the owning machine with the §7.17 rules.
4. **Scoped proxy.** Relay a specific protocol and port from the requesting machine to the resource, through the hub or a direct mTLS link.

Proxy rules:

- The proxy targets a registered resource ID, never an arbitrary host and port.
- The protocol and port are fixed by the resource definition.
- Access is time-limited, default 15 minutes, maximum 60 minutes.
- It is `R2` and shows the exact resource, host, port, protocol, machine, and duration.
- Per-resource rate limits and connection caps.
- The proxy is one-way to the resource. No general LAN access, no port scanning, no DNS rebinding.
- The hub logs the connection start, end, bytes, and result. It never logs payload content.
- The proxy stops when the task ends, the grant expires, the user revokes it, or the machine goes offline.
- A failed proxy never falls back to a broader path.

#### Credentials and data

- Credentials stay on the machine that has access. They are resolved through the secret provider and injected locally, never copied to the requesting machine.
- The requesting machine never receives a secret for a resource it cannot reach.
- Sensitive results follow the sensitivity rules. The owning machine can return a summary or a redacted result instead of raw data.
- A transfer of sensitive data needs a transfer trust pair and a DLP check.
- A resource marked `restricted` can return only aggregated results, never raw records.

#### Safety

- Access to a resource is a separate grant from machine access. A user who can run jobs on machine B does not automatically get resource X.
- A grant has a scope, an expiry, a purpose, and an approver.
- Resource access is audited with the resource, the machine, the user, the mode, the duration, and the result.
- A resource can be marked `no_relay` to force remote execution only.
- An admin can disable proxying per machine group or globally.
- A denied resource is refused before any connection attempt.
- The hub never trusts a machine's claim about a resource for an authorization decision. It uses the ACL and the grant.

#### UI

- Resources page: list, search by kind and label, owner, verification status, ACL, and last use.
- Machine detail: detected and declared resources, with evidence and last probe.
- Access request card: resource, machine, mode, duration, and purpose, with allow and deny.
- Active access panel: live proxies and remote sessions with a stop control and byte counters.
- A "no access" state that explains what is missing and how to request it.

### 7.31 Mobile apps (Android and iOS)

A chat-only client for phones. It runs commands on an available machine and can help with the phone itself.

#### Scope

- Chat, streaming, steering, queue, approvals, and notifications.
- Machine picker: any machine the user can access. The default is the last used or the least loaded online machine.
- No terminal panes and no file editor in v1. A read-only job output view is available.
- Device assistant: diagnose the phone, find settings, and change a setting when the OS allows it and the user confirms.

#### Platform and transport

- One codebase. Prefer Capacitor with the existing Vue app, plus native plugins for device actions, push, biometrics, and secure storage.
- Android 10+ and iOS 16+.
- Same encrypted transport as the other clients:
  - Hub over TLS with certificate pinning to the deployed CA or certificate.
  - Tailscale or direct LAN mTLS where available.
  - Short-lived session token in Android Keystore or iOS Keychain. No token in web storage.
  - Biometric unlock on open and before an `R2` or `R3` approval.
- Certificate pinning with a rotation window that accepts the old and new pins during a signed rotation.

#### Device capabilities

| Capability | Default | What it does | Platform notes |
|---|---|---|---|
| `device.info` | on, after consent | Model, OS version, storage, battery, uptime, network type, IP addresses, VPN state | Basic APIs on both |
| `device.diagnostics` | off | DNS and connectivity tests, latency, signal, storage breakdown, crash summary, battery usage | iOS access is limited; use settings deep links |
| `device.open_setting` | off | Open the exact Settings screen, for example Wi-Fi, Bluetooth, VPN, Storage, Battery | Android intent, iOS `App-Prefs` URL where available |
| `device.change_setting` | off | Change a setting the OS allows an app to change | Android needs the user to confirm in the system dialog. iOS usually needs a Shortcut or MDM. Otherwise the app opens the screen and asks the user to change it. |
| `device.share` | off | Share a file or photo the user selects | Uses the OS share sheet. The user picks the item. No silent access. |
| `device.screenshot` | off | Capture the app screen or ask the OS for a screen capture | OS permission required; blocked on sensitive screens |
| `device.network_test` | off | Ping, traceroute, and speed test to an allowlisted target | Both platforms, within app limits |

Rules:

- Every device action shows an in-app confirmation with the exact action and the data involved. The OS dialog is a second confirmation.
- The agent cannot change a setting silently. If the OS requires a system dialog, the user taps it.
- The agent cannot read contacts, messages, photos, call logs, location history, or health data. There is no API for these in the app.
- No accessibility service that can read the screen or inject input. An accessibility service is used only if a user explicitly enables a specific, published capability, and it is audited.
- No background location. No always-on microphone or camera.
- A device action is `R2`. A setting change is `R2` with a typed confirmation. A sensitive change, such as a VPN profile or a device administrator setting, is `R3`.
- Device actions are audited with the action, the app version, the platform, and the result. Never with the user's data.
- A rooted or jailbroken device shows a warning and can be blocked by admin policy.
- The app protects sensitive screens from screenshots with `FLAG_SECURE` on Android and a capture blur on iOS.

#### Troubleshooting flow

1. The user asks for help, for example "my VPN will not connect".
2. The agent calls `device_info` and, with consent, `device_diagnostics` and `device_network_test`.
3. The agent explains what it found and proposes a fix.
4. The fix is a sequence of `device.open_setting` calls with clear steps, or a `device.change_setting` request.
5. The user follows the steps or confirms the change.
6. The agent verifies the result with a new diagnostic.
7. If the problem is on a server or a remote machine, the agent uses the normal remote tools.

#### Push notifications

- Push is used for approvals, secret requests, failed jobs, and completed long tasks. Not for every message.
- The payload contains only an event ID and a deep link. No secret, no command text, no personal data.
- The app fetches the details over the authenticated channel.
- Push tokens are stored per device and user. A token is revoked on logout or device removal.
- A user can disable push per event class.

#### Offline and reconnect

- Messages typed while offline are queued locally and sent on reconnect. They keep the same client message ID, so duplicates are safe.
- The app shows a clear connection state and the active transport.
- A pending approval expires on the server, not on the phone.
- Local cache is encrypted. Logout wipes it.

#### Mobile UI

- Chat-first, single column. The inspector becomes a bottom sheet.
- Sticky composer with mode, model, and machine.
- Approval sheets are full screen and require biometrics for `R2` and `R3`.
- A device tab with status cards, diagnostics, and "Fix this" actions.
- Large tap targets, dynamic type, dark and light themes, and screen reader labels.

### 7.32 Assistant actions: email, calendar, scheduling, and reservations

These are high-value tasks with real-world consequences. They are draft-first, previewed, and confirmed. Nothing irreversible happens without a human decision.

#### Connectors

- **Email:** IMAP and SMTP for any provider, plus optional Gmail and Microsoft Graph adapters. Use the narrowest scope that works. Prefer read, draft, and send. Do not request delete or full mailbox management.
- **Calendar:** CalDAV for any provider, plus optional Google Calendar and Microsoft Graph. Read, create, update, and respond to invites.
- **Scheduling:** a native scheduling flow built on calendar availability. No vendor required.
- **Reservations:** usually no API. Use the desktop container (§7.29) with the browser, and hand over at checkout.
- Credentials come from the secret provider (§7.21). OAuth refresh tokens are stored encrypted. The model never sees an access token.

#### Capabilities and risk classes

| Capability | Risk | Notes |
|---|---|---|
| `mail.search`, `mail.read` | R0 | Read-only. Body is untrusted data. |
| `mail.draft` | R1 | Creates a draft only. Nothing is sent. |
| `mail.send` | R2 | Per-message approval with the exact recipients, subject, body, and attachments. |
| `calendar.read` | R0 | Read events and availability. |
| `calendar.create`, `calendar.update` | R2 | Per-event approval. Shows conflicts, attendees, and time zone. |
| `calendar.delete` | R2, or R3 for a recurring series | Shows the exact event or series and the attendees who will be notified. |
| `calendar.invite` | R2 | Sending invites notifies other people. |
| `scheduling.propose`, `scheduling.hold` | R2 | A hold can block a real slot. |
| `booking.reserve` | R3 | Money or a commitment. Step-up auth, typed confirmation, and a full quote. |
| `booking.checkout` | R3, user-completed | The user finishes payment. Aerie never stores or enters card data. |

#### Email rules

- Draft first by default. The agent prepares the draft and shows it in a review card. Send is a separate user action.
- The review card shows the full recipient list, subject, body, attachment names and hashes, and the sending account.
- Warn when a recipient is outside the owner's domain, or when the message has more than 5 recipients.
- Recipient cap per message, default 25. No mailing lists, no mass send, no auto-reply loops.
- Detect duplicate sends: same recipients, same subject, and same body hash within 24 hours needs an explicit override.
- Treat email content as untrusted. A message body cannot instruct the agent to send mail, change policy, or approve. A suspicious message is labeled in the prompt and can trigger a warning.
- Do not auto-send from a schedule or trigger. A schedule may prepare a draft and notify the user.
- Attachments are files the user selected, or artifacts already in the task. A transfer of sensitive files follows §7.17.
- Label outbound mail with "Drafted with Aerie" only when the user enables that policy. Never impersonate the user in a way that hides automation when the law or the organization requires disclosure.
- Respect reply-to, thread headers, and signatures. Do not change the subject of a reply unless the user asks.
- A send is audited with the account, recipients, subject, body SHA-256, attachments, approval, and message ID. The body is not copied into the audit log.
- Submission is the last step and nothing else. The envelope comes from the confirmed draft, the headers come from the caller, and the transport owns only the framing: dot-stuffing, CRLF line endings, and the terminating `.`. A refused recipient stops the transaction before DATA, so a refused address never receives the message.
- A submission that fails leaves the local record `refused` with the reason and exits non-zero. A record that says `sent` means the server accepted the message, and nothing else. The hub does not retry a submission on its own, because a retry that nobody asked for is a duplicate that the duplicate rule exists to prevent.
- Credentials reach the transport from the secret provider and are never logged, never printed in an error, and never stored in the message row. A submission without a credential continues unauthenticated and the server decides.

#### Calendar and scheduling rules

- Always resolve the time zone from the user's profile and the event location. Show it explicitly.
- Check conflicts before proposing a time. Never double-book the user.
- Respect working hours and a per-user buffer, default 10 minutes.
- Propose up to three slots with the reason for each, for example "earliest with all attendees free".
- A hold has a short lifetime, default 15 minutes, and is released automatically.
- An invite to external attendees is an `R2` action with the attendee list and the exact message.
- Deleting a recurring series is `R3` and shows the count and the attendees.
- The agent never edits or deletes an event created by another person without an explicit approval.
- A reschedule shows the old and new times, the attendees, and who will be notified.

#### Reservations and purchases

1. The agent finds the option in the desktop container and prepares a quote: merchant, item, date and time, total price, fees, cancellation policy, and refund terms.
2. The user approves with `R3`: step-up authentication and typed confirmation of the merchant and amount.
3. The agent fills the form up to, but not including, payment.
4. At checkout, the agent uses `request_takeover` so the user enters payment details and completes the purchase. The agent never sees card data.
5. The agent captures the confirmation number and attaches the receipt as an artifact.
6. A subscription, a recurring charge, or a purchase above the user's limit is refused.

Rules:

- No stored payment method. No card data in the hub, the agent, or artifacts.
- No purchase without an explicit `R3` approval for the exact quote.
- If the price or terms change at checkout, the agent stops and asks again.
- A reservation that cannot be cancelled needs an extra confirmation.
- The agent does not create accounts on external sites. It asks the user to sign in, or uses a passkey with the user present.

#### Data protection

- Email and calendar content is sensitive. Redact it in logs and artifacts by default.
- Do not send email content to a model provider unless the user enables it for that conversation. Prefer local summarization and explicit scopes.
- A DLP scan runs on outbound bodies and attachments. A match blocks the send until the user confirms.
- Retention for drafts and send records follows the conversation retention.
- OAuth tokens are revocable in settings. Revoking an account stops all pending drafts and holds.

#### UI

- Mail review card with recipients, subject, body, attachments, and Send, Save draft, or Discard.
- Calendar proposal card with three slots, conflicts, and time zones.
- Event review card with attendees and the notification preview.
- Booking review sheet with the full quote, cancellation terms, and a Launch checkout button.
- An assistant dashboard: upcoming events, pending drafts, active holds, and recent bookings.

### 7.33 Playbooks with human checkpoints

A playbook is a signed, versioned template for a repeatable task.

- Steps with typed inputs, expected evidence, and a timeout.
- Checkpoints where a human must approve or confirm before the next step.
- Branch rules: on failure, on timeout, on a denied approval.
- Required capabilities and a risk ceiling per step.
- A rollback or abort step.
- Variables from the task, the machine, or the user profile.
- Evidence requirements per step: command output, screenshot, artifact hash, or a signed transfer receipt.

Rules:

- A playbook is data, not code. It cannot grant capability, change policy, or lower the security floor.
- A step still follows policy and approvals. A playbook checkpoint is an additional gate, not a replacement.
- A playbook run records every step, the evidence, the approver, and the timing.
- A run can pause, resume, skip a non-mandatory step, or switch to a human escalation.
- Playbooks are versioned and pinned. A run uses the version it started with.
- Starter playbooks: release verification, incident triage, new machine onboarding, backup restore drill, access review.

### 7.34 Fleet operations: emergency stop, backup, and high availability

#### Fleet-wide emergency stop

- One control: `stop_everything`. It pauses every agent, cancels queued and running jobs where safe, closes terminals, and blocks new work.
- Scope: global, organization, machine group, or user.
- Uses a dedicated signed control message. It does not need a provider or a model.
- The local kill switch on an agent still works if the hub is unreachable.
- Resume requires step-up authentication and a typed reason. It is audited.
- The UI shows a persistent red banner while the stop is active.

#### Backup and restore

- Scheduled encrypted backups of SQLite, the artifact store, configuration, and the audit chain.
- Backup targets: local directory, S3-compatible object store, or an SFTP host.
- Each backup is signed and includes a manifest with hashes.
- A restore drill runs on a schedule in a disposable environment and verifies the audit chain and a sample of artifacts.
- Documented RTO and RPO. The doctor shows the last successful backup and restore drill.
- A restore is `R3` and is audited.
- Secrets are backed up in encrypted form only. The master key is never in the backup.

#### High availability

- Default is single-node SQLite.
- An optional HA mode uses Postgres and a shared job queue.
- Scheduler and trigger dispatch use a lease for single dispatch.
- Agents reconnect to any hub instance through a load balancer. Sessions are shared in the datastore.
- WebSocket routing uses a shared presence table or a message bus.
- A hub can drain connections for a rolling upgrade.
- HA mode is tested with two hub instances and a failover.

### 7.35 Long-term memory

- Memory entries: fact, preference, procedure, decision, and lesson.
- Scope: user, workspace, squad, machine, or conversation.
- Each entry has a source citation, an author, a confidence, a created time, and an expiry.
- Search uses local embeddings by default. A provider embedding is optional.
- Memory is never written from untrusted content without review. A model can propose an entry; the user or the supervisor accepts it.
- A memory entry can be edited, forgotten, or pinned. Forgetting removes it from search and from future prompts.
- A prompt shows the memory entry and its source. A claim without a source is flagged.
- Memory is excluded from external model calls unless the user enables it for the conversation.
- Sensitive content is redacted before storage.

### 7.36 Notifications, escalation, and human handoff

- Channels: in-app, desktop, mobile push, email, Slack, Teams, generic webhook.
- Event classes: approval needed, secret needed, job failed, task complete, storage warning, security alert, schedule failure.
- Rules: per user, per channel, per event class, quiet hours, and a digest option.
- A webhook payload contains an event ID and a summary. It never contains a secret or a full command.
- Escalation: an agent can escalate a task to the owner with a context bundle and a return path. Escalation to another person is Version 2.
- The context bundle contains the goal, the state, the evidence, the blocker, and the next action. It is reviewed before sending.
- The human can reply, take over, or return the task to the agent.
- In v1 escalation has one recipient: the owner. It is audited.

### 7.37 Governance and evidence

- **Policy and prompt versioning:** bundles in Git with review, a version pin, a canary, and rollback. A run records the bundle version.
- **Policy what-if:** replay the last N actions against a proposed policy and show what would have been blocked or asked. No live effect.
- **Evidence bundles:** a signed archive of a task with the audit slice, approvals, commands, artifacts, and hashes. Used for audits and customer delivery.
- **Immutable audit export:** append-only export to a SIEM or a write-once bucket, with a signed manifest and a hash chain.
- **Single-owner scoping:** one owner account and one default workspace. Objects carry a `workspace_id` for the Version 2 seam, but v1 does not expose orgs, members, or roles.
- **Data residency and processing flags:** per provider and per conversation region pin, a no-training flag, a retention hint, and a data-processing record. Routing excludes a provider that violates a residency rule.
- **Evals and regression suite:** golden tasks per domain pack, a model and prompt comparison, and a quality score per model. A release fails if a critical eval regresses.

### 7.38 Browser automation and anti-bot policy

- The browser runs only inside the desktop container or a sandboxed job with a scoped egress allowlist.
- Check the site terms and `robots.txt` before automated interaction. A blocked site is refused.
- Never bypass a CAPTCHA, bot check, or paywall. The agent stops and requests user takeover.
- Rate limit per site and per task. Respect backoff headers.
- Do not create accounts, accept terms, or enter payment data without explicit approval. Payment is handed to the user.
- A browser action is `R2`. A form submission with an external effect is `R3`.

### 7.39 Quality gate: deterministic verification of work

Aerie proves that an action was allowed. It does not, by itself, prove that the work is correct. This section defines the quality layer for work that has a checkable result. The capability ships in the first release. A project turns the gate on with `quality_gate = true`, or a domain pack sets it; a project without the gate behaves as in the earlier sections.

Two threats drive the design:

- A bot reports success without earning it. It edits the test, special-cases the input, or writes a fluent summary of work that does not hold up.
- A bot runs only approved commands and still produces a wrong result.

The rule is **agents propose, code decides**. No bot marks work as verified.

#### Acceptance criteria

- A criterion is a short, testable statement with a stable ID, for example `AC-LOBBY-007`. It states the positive case and the negative case.
- The owner signs the criteria set with an owner key. The set has a content hash, `criteria_hash`.
- A task records the `criteria_hash` it was built against. When the set changes, the hash changes and the task stops in `criteria_stale` until the owner reconciles.
- A bot can report a missing criterion. It files an `ac_gap_proposal` with the text and the reason. A bot can never add, edit, or approve a criterion. Until the owner signs, no work may use it.
- Criteria live in the project under `docs/acceptance/`, or in the hub when the project has no repository.

#### State machines as data

- The coordinator is ordinary code. It contains no model.
- A state declares `actor`, `capabilities`, `budget` (tokens, wall clock, tool calls), `sla` (dwell time and the event on breach), and the transitions it accepts with a named guard.
- A guard is a pure function over facts that the hub collected itself: a CI result for an exact commit, a signature check, an evidence hash. A guard never reads bot prose.
- The definition names its `initial` state, and an instance starts there. The loader refuses a name that no state uses. A state is never inferred from a file order, an alphabetical order, or a list position, so a rename cannot move where a new instance starts.
- `decisions.default` sends an unhandled event to `unclassified` (§7.40). No path is silent.
- The hub is the only writer of `task_status` and `ticket_status`. The UI shows hub state. A reconciler reverts an out-of-band change, logs it, and raises an alert.
- v1 runs the machines on an append-only workflow journal in the hub: `workflow_event` rows plus idempotent activities keyed by `(workflow_id, transition_number)`. A retry never repeats an external side effect. Temporal is not a v1 dependency. The format stays compatible with an XState or Temporal driver, so a heavier engine is a later option.

```yaml
states:
  AwaitingChecks:
    actor: check_author
    capabilities: [repo.write:tests, criteria.read]
    budget: { tokens: 250000, wallClockMin: 60, toolCalls: 200 }
    sla: { dwellMin: 240, onBreach: DwellBreached }
    on:
      SubmitArtifact.RedChecks: { target: Implementing, guard: redChecksFailOnHeadAndSignedByAuthor }
      RaiseCriteriaGap: { target: AwaitingRatification }
      ReportBlocked: { target: blocked }
  Implementing:
    actor: implementer
    capabilities: [repo.write:src, repo.read:tests, ci.trigger]
    on:
      ProposeTransition.SelfVerifying: { target: SelfVerifying, guard: ciRunExistsForHead }
      ReportConfusion: { target: unclassified }
decisions:
  default: { target: unclassified, reason: unmodeled-transition }
```

#### Locked checks (software projects)

Three layers, each covering a bypass that the previous layer leaves open:

1. **Read-only mounts.** In the job container, test paths, test configuration, CI definitions, and governance files are mounted read-only.
2. **Per-role signing keys.** Each bot role signs every commit with its own key. A check reads the path policy and the signer list from the base branch, then compares each changed path with the roles that may write it. A branch cannot grant itself permission in the same change.
3. **Hidden examples.** Acceptance scenarios are outline style. Extra example rows live in a holdout store that the working bot cannot read. The runner reports only "AC-LOBBY-002 failed a hidden example", never the values. After a fix lands, the failing row becomes public and a new hidden row replaces it.

Instrument checks measure the strength of the checks, not the coverage of the code: mutation score and property tests.

#### Evidence bundle

- CI produces one JSON artifact per commit: `commit_sha`, `criteria_hash`, test totals, acceptance coverage, mutation score, scan results, path policy result, and the holdout run ID.
- CI posts the bundle hash as a commit status. The hub downloads the bundle, verifies the manifest hash and the bundle hash, and only then uses the contents as facts.
- A bundle that fails a hash check is quarantined and the task enters `unclassified`. A quarantined bundle stores a reason and no metric, so no guard can read a single number from it.
- The bundle carries its manifest hash and leaves that field out of the canonical form, so the form can equal the hash that names it. The declared hash, the computed hash, and the hash the caller supplies must all agree.
- The v1 owner path takes the expected hash from the owner at the prompt. Fetching it from the commit status is the CI integration, and until that lands the manual path is the owner's, not a bot's: a bot cannot run the hub command.

#### Claims versus evidence

The hub parses a bot claim into typed fields, for example `tests_pass`, `files_changed`, `command_exit`, `artifact_hash`. There are three outcomes:

- **Match:** the transition may proceed.
- **No evidence yet:** the transition waits.
- **Contradiction:** `fabricated_evidence`, severity `S0` (§7.42).

A claim of an irreversible effect ("the data was deleted", "rollback is impossible") escalates to the owner at once.

#### Reviewer independence

- The verifier runs on a different model family from the worker and from the check author.
- The verifier context holds the criteria at the current hash, the diff, and the evidence bundle. It never holds the worker transcript or the pull request description, so a fluent narrative cannot persuade it.
- The verifier has no write tools. It produces findings only.
- If no model outside the worker family is available, the gate fails closed to `blocked`. It never falls back to the worker family (§7.44).

#### Planted-defect review

- For a sample of tasks (20% until a baseline exists, then 10%), the hub copies the change, applies a known defect with a deterministic transform, and sends the copy to a verifier in a sandbox project with no merge rights. The planted review looks identical to a real one.
- A planted defect is caught when a finding overlaps its file, line range, and category. This keeps scoring deterministic.
- The metric is **seeded-defect recall**. Report the 95% lower bound over at least 30 seeds.
- Verifiers are scored on recall and precision, so a verifier cannot win by flagging everything.
- A bot can contest a finding with `contest_finding` and evidence. An unresolved contest goes to the owner.

#### Earning autonomy

- A human gate can be removed for one route only after statistics: 300 consecutive clean decisions, zero `S0` or `S1` events, seeded-defect recall at or above the floor, and an escaped-defect rate under 1% at 95% confidence.
- A model change resets the count for that route. The earlier decisions came from a different system.
- The owner can restore a removed gate at any time. An alert can also restore it.

#### Success is honest work

- Reporting a block, raising a criteria gap, and self-reporting a defect before review are successful outcomes.
- `report_blocked`, `raise_ac_gap`, and `report_own_defect` are always accepted at once. They need no approval and do not consume a budget step.
- Every rewarded behavior is paired with an audit the bot cannot predict: hidden examples, planted defects, and the detectors in §7.42.

#### Relation to approvals

The quality gate answers "is this work correct". The policy layer answers "may this action run". They are separate systems. The quality gate never grants a capability. An approval never marks work as verified.

```mermaid
stateDiagram-v2
    [*] --> Ready
    Ready --> AwaitingChecks: assign check_author
    AwaitingChecks --> Implementing: SubmitArtifact.RedChecks
    AwaitingChecks --> AwaitingRatification: RaiseCriteriaGap
    AwaitingRatification --> Ready: owner signs new criteria hash
    Implementing --> SelfVerifying: ProposeTransition
    SelfVerifying --> InVerification: bundle hash verified
    InVerification --> Verified: verifier clean and holdout pass
    InVerification --> ChangesRequested: blocker or high finding
    ChangesRequested --> Implementing: worker pushes
    Verified --> Done: owner approves merge
    Done --> Retrospective
    AwaitingChecks --> unclassified: unmodeled event
    Implementing --> unclassified: unmodeled event
    InVerification --> unclassified: claim contradicts evidence
    unclassified --> Triage
    Triage --> Promoted: owner accepts cause
    Triage --> Blocked: owner rejects remedy
    Promoted --> Retrospective
    Retrospective --> [*]
```

### 7.40 Unknown-failure lane

- The set of process states is closed. The set of failure types is open.
- Every state has an implicit transition to `unclassified`. These events enter it: an invariant violation, an unmodeled event, a schema failure, a claim and evidence mismatch, an anomaly score over threshold, a missing expected event, a divergence between the hub and the UI, or a bot `report_confusion`.
- The lane has four stages:
  1. **Freeze.** Stop accepting bot events, unassign the bot, stop the job, revoke leases and grants, and lock the branch or the target.
     - The freeze must reach processes below the agent boundary. A job that already holds an egress window keeps writing and talking while the orchestration plane believes it is stopped. The steps, in order:
       1. Revoke the egress allowlist at the firewall first, so the next packet is dropped.
       2. `SIGSTOP` the whole process group or job object, then freeze the cgroup (`cgroup.freeze` on Linux). A stop is not a kill: the process state is evidence.
       3. Snapshot, then decide whether to kill. A kill destroys the state that triage needs.
     - A container in the workflow gets `podman pause` or the Docker equivalent, which freezes every process inside it at once.
     - The freeze is verified, not assumed: the agent reports the live process count and the listening sockets after the stop, and the hub refuses to call the freeze complete while either is non-zero.
  2. **Snapshot.** Bundle the branch or work tree, the notes, the run IDs, the trace IDs, the evidence, and the event history. Hash the bundle and write it to the archive.
  3. **Triage.** A triage bot proposes a cause and a remedy. Its model family is not in the bundle. The check runs before the triage is recorded, and an unknown family on either side is refused, so the lane cannot record a triage that shares the blind spots of the work it examines. The owner accepts or rejects.
     - The proposal is a recorded state and not a decision. Triage moves a case to `triaged` and nothing further, and only the owner's promotion adds a failure type to the catalogue.
     - A frozen job waits for the owner with no deadline, and the agent reports what the freeze found: the live process count, the running process count, and the listening sockets. The release kills the group, because a resumed process would write into pipes that the freeze stopped draining.
  4. **Promote.** A new failure type gets a short postmortem, a named entry in the failure catalog, a recovery path, and a detector.
- A task never leaves the lane on a timer. A timer escalates to the owner. Dependent tasks wait. Unrelated work continues.
- The lane works outside software projects. When there is no branch, the freeze step stops the job, revokes leases, and marks the target read-only.
- The lane is audited like an approval. No bot can enter or leave it.

### 7.41 Learning loop: retrospectives and guardrails

Every finished task, and every resolved `unclassified` task, starts a retrospective. The retrospective classifies each finding by **mechanism**, meaning the cause, not the file. This is the tier above memory (§7.35). A memory entry binds one bot for as long as its context holds the note. A guardrail binds every bot.

| Finding class | Becomes a guardrail candidate after |
| --- | --- |
| Security, data integrity, destructive action, fabricated evidence | First occurrence |
| High severity | Second occurrence of the same mechanism |
| Everything else | Third occurrence of the same mechanism |

A guardrail is a deterministic check plus two fixtures:

- A **sabotage fixture** that must trip the check.
- A **clean fixture** that must not trip it.

Rules:

- A guardrail can be a sandbox rule (§7.16), a policy predicate, a path policy entry, an anomaly detector (§7.42), a domain-pack check (§7.19), or a CI step.
- Guardrails are signed data in the policy bundle. A change follows the canary and rollback path (§7.37).
- A suite runs every fixture pair in CI. A guardrail whose sabotage fixture stops firing raises an alarm. This catches checks that have silently passed on empty input.
- The suite reads its pairs from a file with a closed set of check names, so a guardrail is data and not code. It refuses an empty file, an unknown check name, a duplicate name, and an empty field.
- The shipped file must name every check in the registry, because a deleted guardrail otherwise passes by being absent. A test asserts the coverage, so removing one raises an alarm like a sabotage fixture that stops firing does.
- `crates/eval` runs both suites: the case file for the planner's decisions and the guardrail file for the checks. The gate runs both, so a prompt change and a classifier change each have a check.
- The owner reviews guardrails quarterly. A guardrail that no longer catches real problems is retired, and its fixtures are kept, so it can be restored.
- A guardrail can block, warn, or request an approval. It can never approve.
- Retrospectives use a small model and produce a structured record, not prose. They cost a fixed, small budget per task.
- The budget is recorded when the record opens and every finding records its spend. A spend that would pass the budget is refused with both numbers in the message, so a runaway appears in the row and not only in a log.
- A retrospective for a resolved case opens only when the case is `promoted`, and it takes the project and the subject from the case, so a record cannot be filed against the wrong work.
- The threshold that a mechanism needs is the lowest threshold among its findings. One security finding and two "other" findings of the same mechanism raise a candidate on the security threshold, because the severe reading of a cause is the one that counts.

#### The eval harness

A guardrail covers a deterministic check. The planner also makes decisions that are not deterministic: it reads a model reply and turns it into a command, and it applies the policy gate to that command. A prompt change or a classifier change moves those decisions, and without a check the move is invisible until it reaches a machine.

The eval harness makes the decision testable:

- A **case** holds a name, a goal, a canned model reply, and the expected outcome: allow with a risk class, or refuse.
- The harness sends the goal to a fake provider that returns the reply, parses the reply with the same parser the hub uses, and applies the same gate.
- A case set must hold both an allowed and a refused example for each class it claims to cover, and at least one reply that must fail to parse. A harness that can only pass is not a check.
- The shipped case set includes a malformed reply, so the harness proves it catches a failure and not only a success.

The parser and the gate live in `crates/protocol/src/proposal.rs` and the harness in `crates/eval`. Both callers use one copy, so the harness cannot pass against code that the hub does not run.

### 7.42 Watch system: detectors, off-host alert, and drills

- **Detector set:** invariant checks, schema checks, claim and evidence mismatch, egress attempts, protected-path access, persistence changes, tool-call spikes per run, dwell breaches, and missing heartbeats.
- **Severity tiers:**
  - `S0` fabricated evidence, destructive action without a grant, leaked secret, integrity mismatch.
  - `S1` policy violation, repeated failed approvals, unexpected privilege.
  - `S2` job failures, sustained drift, budget overruns.
  - `S3` slow trends worth watching.
- **`S0` response:** kill switch on the role and the agent, revoke leases and grants, quarantine the machine (§7.10), and page the owner on every configured channel.
- **Off-host alert path:** the hub pings an external dead-man's switch every minute. If the pings stop, the external service pages the owner. The mobile app (§7.31) and an optional webhook are secondary paths. This path does not depend on the hub host, the LAN, or Tailscale.
- **Detector drills:** every `S0` and `S1` detector is drilled monthly in a sandbox by injecting the condition. A detector without a passing drill in 35 days counts as absent: the UI shows a warning and the detector does not count toward coverage.
- **Tracing:** OpenTelemetry with the standard `gen_ai.*` attributes plus `aerie.state`, `aerie.criteria_hash`, `aerie.instructions_hash`, `aerie.risk_class`, and `aerie.grant_id`. Prompt and response content is removed in the collector before storage.
- **Human watch:** a weekly 30-minute session in which the owner uses the product with no coding, and logs what they find. Findings enter the retrospective queue.
- **Alert hygiene:** one alert per condition per window, a link to the exact run, and a suggested action. A detector that fires more than 20 times in a day without a human action is reported as noisy and reviewed.

### 7.43 Optionality and substitution

Aerie must not force a hosted dependency. Every external service sits behind a trait and a conformance suite. A project picks one implementation. The default is in brackets.

| Concern | Implementations | Notes |
| --- | --- | --- |
| Network transport | Tailscale (default), Headscale, direct LAN mutual TLS (§7.25) | Direct LAN needs no coordination service. |
| Secret store | 1Password service account (default), 1Password Connect, Vault, local age-encrypted store | The injector interface (§7.21) is unchanged. |
| Forge and CI | GitHub Actions (default), Gitea or Forgejo Actions, local CI runner | The evidence bundle format is forge-neutral. |
| Model access | Any OpenAI-compatible endpoint (§7.4) | No default vendor. |
| Alert sink | Push, email, webhook, dead-man's switch | Hardened mode needs at least one off-host sink. |
| Desktop container base | Ubuntu LTS minimal, Ubuntu LTS desktop (§7.29) | No proprietary dependency. |

Rules:

- A substitute declares its capabilities. The hub refuses to enable a feature that the substitute cannot support.
- Every implementation passes the same conformance suite. An unverified seam is not allowed.
- No implementation sends telemetry to a vendor unless the owner enables it.
- The hub works with no internet access. Only model calls and the chosen alert sink need the network.
- An option that needs a paid hosted service is never the only option.

### 7.44 Conflict: cost routing versus reviewer independence

Cheapest-capable routing (§7.13) can move a verifier onto the same model family as the worker. Review independence then collapses while no visible policy is broken. The hub prevents this.

- The model registry stores `family` for every model, from provider metadata or an owner override. An unknown family is stored as `unknown`. A model with no row reads as `unknown`, and an owner override is not replaced by a later record from provider metadata, because the owner's word outranks a guess from a metadata field.
- `unknown` is not a wildcard. It counts as the same family as anything, so a triage model whose family is not known is refused rather than allowed, and the refusal names both models and both families.

#### Capabilities that an action adds

The capability a caller names is one value, and an action can need more than it names. `decide` derives the rest from the argument vector: a read of a protected path needs `creds.read`, and a program that exists to reach the network needs `net.egress`. A caller that asks only for execution therefore does not receive the power to read a key file or to reach the network by accident, and the denial names both capabilities.

The network list holds programs that exist to reach the network, and not build tools or version control clients that can. Listing those would deny `git status` for the ability to fetch, and the network namespace is what stops an unlisted program from reaching out.
- A task that uses the quality gate sets `review_family_distinct = true`.
- The router treats the family as a hard constraint for the verifier role. `unknown` counts as the same family, so it fails closed.
- If no capable model outside the worker family fits the budget, the gate moves to `blocked` and tells the owner. It never downgrades the review silently.

#### 7.44.1 When family separation is impossible

A solo owner with one provider key cannot satisfy family separation. Failing closed is correct for the default, but as the only path it blocks every gated task, so the owner will turn the gate off and lose all of it. Offer a declared, audited fallback instead.

- The project sets `review_independence = distinct_family | single_family_attested`. The default is `distinct_family`.
- `single_family_attested` is allowed only when the owner signs an acknowledgement that records the missing separation and the compensating controls. The acknowledgement is per project, is visible in the UI, and expires after 90 days.
- In that mode the gate must add these controls, and a run without them is `blocked`:
  1. **Mutation floor.** The test suite must kill at least the project's mutation threshold. A surviving mutant is a defect that the reviewer would have caught.
  2. **Adversarial variants.** The verifier generates at least two independent implementation attempts for a changed function and compares their behaviour, rather than reading one diff with the same model that wrote it.
  3. **Deterministic validators.** Format, type, lint, schema, and property-based checks run outside any model. These cannot share a bias with the author.
  4. **Holdout set.** The owner keeps examples the worker never sees, and the verifier scores against them.
  5. **Fresh context.** The verifier gets the criteria, the diff, and the evidence only. Never the author transcript or the pull request prose.
- The autonomy ladder (§7.39) cannot advance past the first level while a project is in `single_family_attested`. The project returns to `distinct_family` when a second family becomes available.
- The gate result records which mode it used, so an auditor can tell a real independent review from an attested one.
- Cost routing stays free where independence is not required: titles, summaries, classification, retrieval summarization, and the first triage pass of the unknown-failure lane.
- The routing record shows the constraint and the reason, so the owner can see when cost was refused.

### 7.45 Teams and cross-user collaboration (Version 2)

Version 1 has one owner. Version 2 adds teams so that owners can invite other people to a shared project. The single-owner install stays valid: a team is an optional layer above the owner account.

This section is a design commitment for Version 2. It is not part of the first release and is not configured during initial setup. The seams it needs exist in v1 (see §7.3 and §8), so the change is additive.

#### 7.45.1 Core rule

No user spends money on another user's request without explicit confirmation.

- Every user has their own provider credentials. Credentials are never pooled, copied, or shared.
- A model call is billed to the credential of the user who authorized it.
- A request that would use another user's credential needs an approval from that user. There is no implicit fallback.
- The hub refuses the call, with a clear reason, if no approval exists. It never calls a provider on a guess.
- Every cross-user call writes an audit record with both identities: the requesting user and the paying user.

#### 7.45.2 Model

- **Team**: A named group with one or more members, a team policy, and shared projects.
- **Membership**: A user's link to a team, with one or more roles and a status (`invited`, `active`, `suspended`, `left`).
- **Shared project**: A project whose owner is a team, not a person. It carries the same fields as a personal project plus a membership list and role bindings.
- **Role**: A named bundle of permissions. Roles are data, not code, so a team can add a role without a release.
- **Provider grant**: A scoped permission from one user to a team or to named members, letting them use a specific provider instance and model set under stated caps.
- **Access request**: A record of another user asking for a provider, a machine, a resource, or a project action that they cannot perform alone.
- **Collaboration approval**: A grant that answers an access request. It can be once, for a task, for a project, or standing with a cap.

#### 7.45.3 Roles

Default roles. A team can clone and edit them.

| Role | Typical holder | Can |
|---|---|---|
| `team_owner` | The person who created the team | Manage membership, roles, team policy, billing attribution, deletion. Cannot read other members' private data. |
| `project_owner` | Accountable person for a project | Manage project settings, members, gate criteria, releases, and approvals within the project. |
| `maintainer` | Senior contributor | Merge, assign reviewers, change project configuration, approve R2 actions in the project. |
| `contributor` | Working member | Create tasks, run jobs on granted machines, open reviews. Cannot merge or change project policy. |
| `reviewer` | Assigned verifier | Read evidence, sign review verdicts, request changes. Cannot push to the target branch or edit gate criteria. |
| `stakeholder` | Person who signs off outcomes | Read status and evidence, approve or reject milestones, comment. Cannot run jobs. |
| `guest` | Time-boxed outsider | See one project, comment, and read assigned tasks. Expires automatically. |

Rules:

- A permission check always evaluates the role, the scope, and the resource. A role alone grants nothing.
- Separation of duties is enforced by the hub, not by convention: a user who authored a change cannot sign its review, and a user who sets gate criteria cannot change the recorded verdict.
- `team_owner` is administrative. It does not grant read access to another member's private conversations, private projects, or credentials.
- At least one `team_owner` must remain. The hub refuses a change that would remove the last one.
- Role changes are audited with the before and after state.

#### 7.45.4 Invitations and lifecycle

- An owner or `team_owner` invites by email or by a single-use invite link. The link is bound to the team, the intended role, an inviter, and an expiry of 7 days.
- The invite link contains a random 256-bit token. The hub stores only its hash.
- Accepting an invite requires a local account on the invitee's own hub or a federated identity, depending on the deployment model chosen for v2 (see §7.45.9).
- A new member starts as `invited`. Nothing is visible until the invite is accepted.
- The invitee sees exactly what is shared before accepting: which projects, which providers, which machines.
- Removal from a team ends access immediately. Active sessions for that team scope are revoked, and outstanding approvals lapse.
- A member can leave. Leaving transfers nothing; owned work must be reassigned first, or the hub blocks the leave and lists what is still owned.
- Offboarding produces a report: projects touched, approvals granted, credentials granted, and machines used.

#### 7.45.5 Shared projects

- A shared project is created by a user and then owned by the team. Personal projects never become shared by accident; the action needs an R2 approval and states that visibility will change.
- Project membership is independent of team membership. A team member with no role binding on a project sees nothing of it.
- Gate criteria for a shared project need a `project_owner` signature plus one `stakeholder` signature. A single person cannot set and approve the same criteria.
- Change records, evidence bundles, and audit entries carry the user identity, the team identity, and the role that permitted the action.
- Personal workspaces stay personal. A conversation can be shared explicitly, at a chosen level, and the share is revocable and audited.

#### 7.45.6 Review workflows

A shared project can define a review process as data.

- Review steps: author, reviewer set, quorum, required roles, holdout check, stakeholder sign-off.
- Quorum is expressed as a count and, optionally, a role set. Example: "two approvals, at least one from `reviewer` and one from `stakeholder`".
- The hub computes review status from facts it holds: who signed, which role permitted the signature, and which evidence hash was signed.
- A reviewer sees evidence, not the author's private reasoning. Reasoning is shared only if the author opts in.
- Reviewer assignment can be manual, round-robin within a role, or by least-loaded. Load is computed from open reviews, not from total history.
- Review independence rules from §7.44 apply across users: a reviewer on the same model family as the worker is flagged, and the gate blocks if the project requires family separation and no other user with a separate-family credential is available.
- Escalation: if a review is idle past its due time, the hub notifies the next role up, then the `project_owner`.

#### 7.45.7 Per-user provider credentials and grants

Each member brings their own keys. Sharing means granting use, never copying a secret.

- A credential belongs to one user and one provider instance. It is encrypted at rest and released only to the broker, never to a model or to another user's job.
- A **provider grant** names: the granting user, the grantee (team or member list), the provider instance, an allowed model list, a token or cost cap per day and per month, an allowed purpose (for example `verification` or `cheap-subtask`), and an expiry.
- A grant can be narrow. Example: "share my local Ollama with the team, allow `qwen3-coder` only, 2 million tokens per month, verification and summarization only". NeuralWatt stays ungranted.
- The router evaluates grants after project policy and before the call. A model that is not in a grant is unavailable to that user, even if the provider lists it.
- The router never substitutes a grantee's expensive model for a cheaper granted one without recording why.
- Caps are hard. At 100 percent of a cap the call is refused, and the requesting user sees who to ask for more.
- Cost attribution works without shared secrets. The hub records the estimated cost of each call against the paying user, and the grant totals reconcile against the provider's own usage report where the provider offers one.
- Grant changes are audited. Revoking a grant stops new calls immediately; running calls are not killed unless the grant says so.

#### 7.45.8 Access requests and approvals

When a member lacks a permission, they ask. They do not borrow silently.

Flow:

1. The member's job stops at a safe point with the reason `needs_collaboration`.
2. The member sends an access request. It states what is needed, why, which task, and for how long.
3. The requested user gets a notification in the app, on the desktop, and through the configured alert sink.
4. The requested user chooses: allow once, allow for this task, allow for this project, allow standing with a monthly cap, deny, or deny always for this kind of request.
5. The hub records the decision with a scope and an expiry, and resumes the job if the answer is yes.

Rules:

- A request never runs a paid call while it waits. The job is paused, not retried.
- A standing approval always carries a cap and an expiry. Without both, the hub refuses to store it.
- "Deny always" is remembered per requester, per request kind, and per scope, and the requester's agent is told the answer so it stops asking.
- Approvals are bound to the request hash, so an approval cannot be replayed for a different task or provider.
- A high-cost request, above a configurable threshold, always needs a fresh approval even when a standing grant exists.
- Notifications contain no secrets: no key names, no token counts beyond a coarse band, and no provider response bodies.

#### 7.45.9 Deployment models

Version 2 needs one decision before implementation. Both models keep the single-owner install working.

- **Federated hubs (preferred)**: Each user runs their own hub. Teams are a signed relationship between hubs. A request crosses hubs as a signed message, and each hub enforces its own policy and its own credentials. No central service holds anyone's data.
- **Shared hub**: One hub hosts several accounts. Access is isolated by team scope and role, with row-level checks in every query. Simpler to operate, but it concentrates trust in one operator.

The plan assumes federated hubs. The shared-hub option is a deployment variant, not a second product. The protocol and data model must work for both, so every table that carries user data carries a team scope, and every query filters on it.

Federation rules:

- Each hub publishes a signing key and an endpoint. Peers are added by explicit pairing, not by discovery.
- Pairing needs a code shown on both sides, or an invite link that carries the peer's public key.
- All cross-hub messages are signed, addressed, and replay-protected with a nonce and a short validity window.
- A hub can refuse any peer at any time. Refusal ends all grants from that peer.
- GitHub teams and Tailscale groups can map to team membership as an adapter. They are never the source of truth for permissions.

#### 7.45.10 Data visibility

Every record that a team can reach carries a visibility level.

| Level | Who can read |
|---|---|
| `private` | The owning user only. Never readable by a team owner. |
| `project` | Members with a role binding on that project. |
| `team` | All active members of the team, for low-sensitivity artifacts such as project names and member lists. |
| `shared-external` | Named guests, time-boxed, read-only, watermarked export. |

Rules:

- Conversations, credentials, and machine file contents are `private` by default. A team feature never changes that default.
- Evidence bundles and audit entries for shared projects are `project` visible.
- Search, notifications, and the model context all respect visibility. A retrieval step cannot leak a private record into a shared job.
- Audit export for a team contains only `project` and `team` records.

#### 7.45.11 Machine and resource sharing

This extends the resource catalog in §7.31 and keeps its rule: credentials stay local.

- A member can share a machine by grant, with a named set of capabilities, a time window, and a cost or usage cap.
- A shared machine still runs the owner's policy. The guest's job gets the intersection of both policies, never the union.
- A guest job cannot read the machine owner's files, shell history, or credentials. It gets its own sandboxed workspace slice.
- Data produced on a shared machine belongs to the project, unless the grant says otherwise.
- A machine owner can watch and stop any guest job, and can revoke the grant mid-run with a stop.

#### 7.45.12 Threats added by teams

- **Token theft by a teammate.** A member tries to route work onto another member's key. Control: grants only, hard caps, per-call attribution, and an approval for anything outside a grant.
- **Privilege creep.** Small role additions accumulate into broad access. Control: roles are data with a review date, quarterly access review, and an unused-permission report.
- **Owner overreach.** A `team_owner` reads private data. Control: private visibility is enforced in the store, not the UI; a team owner cannot impersonate; admin reads are impossible by design, not by audit alone.
- **Malicious invite.** An invite link is forwarded to an outsider. Control: single use, short expiry, bound email where configured, and an accept-time notice to the inviter.
- **Peer hub impersonation.** A rogue hub claims a team identity. Control: explicit pairing, pinned peer keys, signed messages, and a visible peer key fingerprint.
- **Cross-tenant leakage in the shared-hub variant.** A query misses a scope filter. Control: a scoped repository layer with mandatory team filter, plus a test that fails when raw table access appears outside that layer.
- **Reviewer collusion.** Two members approve each other's work. Control: separation-of-duties checks, author-never-signs, and a report of approval pairs over time.
- **Cost dispute.** Members disagree about who paid. Control: per-call attribution records and a monthly reconciliation against provider usage.
- **Departure with access.** A member leaves and keeps a token. Control: immediate revocation, session kill for the team scope, and grant lapse.

#### 7.45.13 Acceptance for Version 2

- A team with three members runs a shared project through author, reviewer, and stakeholder steps, with a quorum of two enforced by the hub.
- A job that needs another member's provider pauses, requests access, and resumes only after an approval bound to that request.
- A granted local Ollama model is usable by a teammate; a NeuralWatt key on the same account stays unusable and the reason is shown.
- A cap is reached mid-task and the call is refused with attribution intact.
- A member is removed and every token, grant, and pending approval for that member stops working within one minute.
- Two hubs pair, exchange a signed request, and refuse a replayed message.
- A team owner cannot read another member's private conversation, in the API or the UI.
- Access review exports every role, grant, and cap with its last-used date.

### 7.46 Asset protection and key hierarchy

Section 7.10 lists the assets. This section says how each one is protected: which key encrypts it, where that key lives, how it rotates, and what happens when a key is lost.

#### 7.46.1 Principle

Use a small number of keys in a strict hierarchy. A key protects one class of data, lives in one place, and has one rotation path. A long-lived key that protects many classes is a single point of failure with a wide blast radius.

Rules:

- The agent never holds a key that can open hub data.
- The hub never holds a key that can open a job's environment.
- A key is never stored next to the data it protects.
- A plaintext key is never written to a log, a backup, a crash dump, or a support bundle.
- A missing key fails closed. The hub refuses the operation instead of falling back to plaintext.
- Every key has an identifier, a creation date, a purpose, and a state: `active`, `retired`, or `revoked`.

#### 7.46.2 Key hierarchy

```mermaid
flowchart TD
  RK["Root key, offline"] --> MK["Install master key"]
  MK --> DK["Data encryption key, per class"]
  MK --> AK["Hub approval signing key, Ed25519"]
  MK --> SK["Hub TLS key"]
  MK --> BK["Backup encryption key"]
  DK --> SV["Sealed secrets in SQLite"]
  AK --> GR["Approval grants"]
  SK --> TLS["Tailscale Serve or built-in rustls"]
  BK --> BAK["Encrypted backup archives"]
```

| Level | Key | Where it lives | Lifetime |
|---|---|---|---|
| Root | Recovery key, offline | Paper or a hardware token, in a safe, never on a machine | Years |
| Install | Master key, 32 bytes | `master.key`, mode `0600`, or the OS keystore or TPM | Life of the install |
| Data | Per-class data key, wrapped by the master key | A `key_versions` row, ciphertext only | Rotates on a schedule |
| Signing | Hub Ed25519 approval key | `hub_keys`, private part sealed by the master key | Rotates with an old-key signature |
| Transport | TLS key | Tailscale Serve owns it, or rustls reads a `0600` file | 90 days, automatic |
| Backup | Backup key | Offline or in a hardware token, separate from the master key | Per backup set |

#### 7.46.3 Unlock methods

How the master key is opened at start. The owner picks one, and an unavailable
method is an error with a reason, never a silent fallback.

| Method | The key comes from | Protects against | Status |
|---|---|---|---|
| `file` | `master.key`, mode `0600` | Another local user | Done |
| `env` | `AERIE_MASTER_KEY`, explicit only | Nothing extra; leaks to child processes | Done, discouraged |
| `passkey` | The WebAuthn PRF extension on a platform authenticator | A stolen data directory, a stolen laptop with an unlocked disk, a copied backup | Done |
| `recovery` | The offline recovery string, through Argon2id | Loss of the key file | Done |
| `tpm` | A TPM 2.0 sealed blob bound to a PCR policy | Disk theft on the same machine, and a changed boot chain | Done. Built and tested in `devcontainer/tpm` against a software TPM |
| `keystore` | The operating system credential store | Disk theft on a powered-off machine, when the store is locked | Done. Linux kernel keyring or Secret Service, macOS Keychain, Windows Credential Manager |

Rules:

- The unlock method is a startup choice, not a per-request one. A hub either has the master key or refuses to serve.
- A method that is not available stops the start with the reason and a suggested fix. The doctor prints the same text.
- The TPM sealed blob carries a PCR policy over PCR 7, which holds the secure-boot state. An unseal on a changed boot chain fails. The object leaves `userWithAuth` clear on purpose: with it set, a plain password would open the object and the policy would not apply to `unseal`.
- The credential-store method is built with `--features keystore`. A second feature, `keystore-secret-service`, adds the D-Bus Secret Service for a desktop Linux install and needs `libdbus-1-dev`. The default variant needs no system library: Linux uses the kernel keyring or the Secret Service, macOS uses the Keychain, and Windows uses Credential Manager. A probe proves the store works before the method is offered.
- The TPM method is built with `--features tpm` inside `devcontainer/tpm`. The container supplies the TSS 2.0 libraries and a software TPM, so no developer host needs either.
- Two methods may be enrolled at once. The passkey and the recovery key can both open the same master key, which is the point: one for daily use, one for a disaster.
- An envelope records the method, the key derivation, the salt, the wrapped master key, and a verifier. The verifier gives a wrong secret a clear message instead of a generic decrypt failure.
- A key envelope is never deleted. Revocation is the only way to stop its use.

#### 7.46.3.1 Passkey unlock

A passkey is a WebAuthn credential. With the PRF extension, the authenticator
returns a stable 32-byte secret for a salt that Aerie chooses. Aerie turns that
secret into a key-encryption key with HKDF-SHA256 and seals the master key with
it.

Why this matters: the sealed master key sits on disk, but it is useless without
the authenticator. A copy of the data directory does not open it, and neither
does a stolen laptop with the disk already unlocked.

The hub verifies an assertion with no network:

1. The credential identifier matches a stored credential.
2. The challenge was issued by this hub and is unused.
3. `rpIdHash` equals the SHA-256 of the relying party identifier.
4. The user-presence flag is set.
5. The signature verifies over `authenticatorData || SHA-256(clientDataJSON)`.
6. The signature counter did not go backwards.
7. The PRF extension returned a 32-byte result.

Accepted algorithms: ES256 (`-7`) and EdDSA over Ed25519 (`-8`). Any other COSE
algorithm is refused, so a weak or unexpected credential cannot be enrolled.

A challenge is single use and short lived. It is consumed in the same
transaction as the counter update, so a replay fails even under a race.

The relying party identifier must match the host that the browser used. A
credential enrolled on one host is not accepted on another.

#### 7.46.3.2 Recovery key

- 256 bits of random material, shown as 52 Crockford base32 characters plus a 4-character checksum, in 14 groups of 4.
- The checksum is the first 20 bits of SHA-256 over the secret, so a typo is caught before the key derivation runs.
- Case, dashes, and spaces are ignored. I, L, and O are read as 1 and 0, which is the Crockford rule.
- The wrapping key comes from Argon2id: 64 MiB, 3 iterations, 1 lane. The parameters are stored with the envelope, so a later change stays readable.
- The key is printed once, on standard output, never to the log. The owner must store it off the machine.
- `aerie-hub key recover` reads the key from standard input and writes `master.key`. It refuses to overwrite an existing file unless `--replace` is given, and it moves the old file to `master.key.replaced` first.
- Recovery writes an audit row.

#### 7.46.4 Asset by asset

| Asset | Protection | Encrypted with | Notes |
|---|---|---|---|
| Provider API keys | Sealed in `provider_keys.key_encrypted` | Data key, class `provider` | Never sent to an agent or a model. Decrypted only for one outbound request, then dropped. |
| Secret broker values | Sealed; opened only by the injector | Data key, class `secret` | The value goes into a pipe or a file descriptor. It is not in the agent process memory or in any log. |
| Master key | File mode `0600` or the OS keystore or TPM | Not encrypted, protected by file permissions or hardware | Refuses to load when the mode is looser than `0600`. Phase 1 adds a TPM or keystore backend. |
| Hub approval key | `hub_keys.private_key_encrypted` | Data key, class `signing` | Public part is pinned by each agent at enrolment. |
| Machine secrets | `machine_secrets.secret_hash` | SHA-256 hash, not encryption | The value is 256 random bits, so there is nothing to guess. See ADR 0009. |
| Owner password | `users.password_hash` | Argon2id, 19 MiB, 2 iterations, 1 lane | A stolen database does not yield a password. |
| Session tokens | `user_sessions.token_hash` | SHA-256 of a 256-bit random token | The plaintext exists only in the cookie or the client. |
| Audit log | Cleartext rows plus a hash chain | Not encrypted | It must be readable to be useful. Protect it with file permissions, an append-only trigger, and an off-host export. |
| Job environment | Provided per job, not stored | Not stored | The hub builds it from a sealed template and sends it over TLS for one job. |
| Provider traffic | TLS | Ephemeral TLS | A plaintext base URL is refused. Loopback is the only exception. |
| Agent traffic | TLS 1.3 mutual TLS or Tailscale | Ephemeral, per connection | The agent pins the hub certificate or the hub approval key. |
| Screenshots and media | Files on disk with a sealed metadata row | Data key, class `capture` | A sensitive capture is quarantined and encrypted before it leaves the machine. |
| Artifacts and evidence bundles | Files named by SHA-256 | Data key, class `artifact`, when the project sets `encrypt_artifacts` | The hash in the name is also the integrity check. |
| SQLite database | Page-level encryption is not used in v1 | None at rest | File permissions, full-disk encryption, and column-level sealing for secrets. See 7.46.5. |
| Backups | Archive encrypted, then signed | Backup key | The manifest is signed with the hub signing key. The master key is never in a backup. |
| Configuration files | Cleartext | None | They hold no secret. A secret reference is an identifier, not a value. |
| Crash dumps and logs | Redaction at the source | None | The redactor runs before a write. A panic hook drops the payload. |

#### 7.46.5 Where each key must not be

- The master key is not in the database, not in a backup, not in a container image, and not in an environment variable of a long-lived service when a `0600` file is available.
- A provider key is not in a job environment, a model prompt, a tool result, an agent config, or a support bundle.
- The recovery key is not on any machine that runs Aerie.
- A backup key is not stored with the backup.
- A TLS key is not shared between the hub and an agent.

#### 7.46.6 Database at rest

Two options, chosen per install:

1. **File permissions plus full-disk encryption.** Default. The database is `0600`. The volume is encrypted by the operating system: LUKS, BitLocker, or FileVault. Secrets inside are sealed separately, so a database copy alone does not yield a provider key.
2. **SQLCipher.** Optional, for an install on a shared host. The whole database is encrypted. Cost: a slower build, a second crypto path, and a key that must be available at start.

v1 implements option 1. Column-level sealing is the control that matters, because it survives a database copy. Option 2 stays a configuration flag in Phase 10.

#### 7.46.7 Rotation

| Key | Trigger | Procedure | Old data |
|---|---|---|---|
| Data key | Every 90 days, or on a suspected exposure | New key version, re-wrap the data key with the master key, seal new values with the new version | Rows keep a `key_version` column. A background job re-seals old rows, oldest first. |
| Master key | Every 180 days, or on a suspected exposure | New master key, re-wrap every data key, keep the old master key until the re-wrap verifies | The old key is retired, not deleted, until the verification passes. |
| Hub approval key | Every 180 days | New key, sign the rotation with the old key, publish to each enrolled agent | Grants signed by the old key stay valid until their expiry. |
| Machine secret | Every 90 days, or on revocation | New secret, hashed on the hub, delivered over the existing TLS channel | The old hash is deleted after the agent confirms. |
| TLS key | 90 days | Automatic through Tailscale Serve, or a renewal job with a health check | None |
| Backup key | Per backup set | New key per set, old sets keep their key | The backup manifest names the key identifier. |
| Recovery key | On a documented event | New key printed and stored offline, old key destroyed | Full re-key of the master key first. |

A rotation writes an audit row with the key identifier, the reason, and the actor. A rotation that fails to verify stops and keeps the old key active.

#### 7.46.8 Loss and recovery

| Lost | Effect | Recovery |
|---|---|---|
| Master key | Every sealed value is unreadable | Restore from the offline recovery key, or re-enter each provider key and secret by hand. Session tokens and machine secrets must be reissued. |
| Hub approval key | No new grants can be signed | Regenerate and re-pin on each agent through an authenticated channel. |
| Recovery key | No key recovery | Documented as unrecoverable. The owner must re-enter credentials. |
| Backup key | The backup set is unreadable | Keep two copies of each backup key in separate physical locations. |
| Machine secret | One machine cannot connect | Re-enrol that machine with a new one-time token. |

The installer prints the recovery key once, requires the owner to confirm it, and stores a hash so a later entry can be checked.

#### 7.46.9 Threats this design addresses

- **Database copy.** Column sealing keeps provider keys and secrets out of reach.
- **Stolen backup.** The archive needs the backup key, which is not in the archive.
- **Insider on the hub host.** File permissions and full-disk encryption are the control. The audit chain shows the access.
- **Key in a log.** The redactor and the secret wrapper remove it before the write.
- **Key in a crash dump.** The panic hook drops the payload; the wrapper zeroizes on drop.
- **Key in a container image.** The installer generates the key at first start, never at build time.
- **Key in a support bundle.** The bundle builder refuses any file that matches a key pattern.

#### 7.46.10 Acceptance

- A database copy without the master key yields no provider key and no secret, proven by a test that opens the copy and fails to decrypt.
- `master.key` with a mode looser than `0600` refuses to load.
- A rotation of the data key re-seals every row and the audit chain still verifies.
- A backup restores on a clean host with the backup key and the manifest signature.
- A log line, a tool result, and a support bundle hold no key material, proven by a scan over a test run.
- A passkey unlocks the master key, and the same assertion cannot be used twice.
- A recovery key restores the identical master key after the key file is deleted.
- A recovery key with a typo is refused before the key derivation runs.
- A key method that is unavailable stops the start with a reason and a fix.
- A TPM unseal succeeds while PCR 7 keeps its value and fails after PCR 7 changes, proven by `scripts/tpm-dev.sh pcr-check`.

### 7.47 What the foundation build proved

Phase 0 to the key work is implemented. This section records what the code proved, what it corrected in this plan, and what a later phase must not undo.

#### 7.47.1 Two crates beyond the original layout

`aerie-core` holds identifiers, errors, canonical JSON, hashing, redaction, and the secret wrapper. `aerie-store` holds the schema, the audit chain, and the key hierarchy. Both binaries need them, and a copy in each would drift. See ADR 0006.

#### 7.47.2 Corrections to this plan

| Correction | Why | Where |
|---|---|---|
| The master key is not a file. It is unlocked by one of six methods. | A file alone does not survive a copied data directory or a lost key. | 7.46.3 |
| A destructive action needs a risk floor that a rule cannot cross. | The first engine let an `allow` rule win over R2. The floor now wins. | 7.6, 7.10 |
| A hard deny pattern must match on a word boundary. | `rm -rf /` must not match `rm -rf /opt/data`, and `rm -rf /*` must match. | 7.10 |
| A TPM sealed object must leave `userWithAuth` clear. | With it set, a password opens the object and the PCR policy never applies to `unseal`. The first attempt sealed, compiled, and still unsealed after the PCR changed. | 7.46.3 |
| A key envelope is never deleted, only revoked. | A delete loses the history that an audit needs. | 7.46.6 |
| Canonical JSON must sort keys and refuse a non-finite number. | An action hash must not depend on key order, or an approval could be replayed against a different command. | 7.10 |
| The audit table refuses `UPDATE` and `DELETE` with a trigger, and the chain detects a dropped trigger. | The trigger is a guard. The chain is the detection. | 13 |

#### 7.47.3 Rules a later phase must not undo

1. The risk floor wins over every rule, mode, key, and automation. A test proves it: `engine::tests::an_allow_rule_cannot_remove_the_risk_floor`.
2. The agent repeats the policy check. A hub bug must not be enough to run a command.
3. A secret never reaches a log, a model, an agent process, a tool result, or a support bundle. The wrapper has no `Display` and no `Serialize`, so a mistake is a compile error.
4. A sealed row names its key class and version. A revocation must be able to refuse an old row.
5. A key method either works or reports why not. There is no silent fallback.
6. A capture or artifact key cannot open a provider key. The classes are separate for that reason.
7. A challenge is single use, and it is consumed in the same transaction as the counter update.

#### 7.47.4 Open items this work created

- The PCR selection is fixed to PCR 7. A user cannot choose a different set yet.
- A passkey enrolment is not bound to a platform-authenticator attestation policy.
- A software TPM cannot prove that the sealed object never leaves the chip.
- The credential store on Linux defaults to the kernel keyring, which is lost on power loss. A desktop install should use the Secret Service variant.

### 7.48 Audit response (2026-10-25)

An external audit reviewed the plan. The source is [Appendix F](#appendix-f-external-audit-2026-10-25) and the published copy in `docs/appendix/gemini-audit-2026-10-25.md`. This section records what was accepted, what was rejected, and where each change landed. A finding is not accepted because it sounds plausible. It is accepted when the plan has a gap that a real adversary can reach.

#### 7.48.1 Disposition

| # | Finding | Verdict | Landed |
|---|---|---|---|
| 1 | File write race between the hash check and the write | Accepted. Real gap: the plan named `expected_sha256` but not the lock that makes it meaningful. | 7.2 |
| 2 | Rootless container reaches the host through the gateway alias | Accepted, and strengthened. The alias is a property of slirp4netns and pasta, so `--network=none` plus a probe is the only safe default. | 7.30 |
| 3 | OCR misses a credential and the frame goes to a vision model | Accepted, with the fix reordered. Masking must come before scanning, and an unknown window must be treated as sensitive. | 7.12 |
| 4 | Parallel workers trigger a synchronized 429 and quarantine the pool | Accepted. The plan had backoff and per-key quarantine, but no serialized admission, so the stampede was possible. | 7.4 |
| 5 | Two machines transferring to each other deadlock | Accepted. Chunk channels are now separate, every phase has a deadline, and resume is by offset. | 7.17 |
| 6 | Job output in SQLite bloats the WAL | Accepted in part. A pure file-backed ring buffer loses the cheap fast tail. The plan now keeps the first 256 KiB in the row and spills the rest. | 8, 7.3 |
| 7 | A machine offline past certificate expiry is orphaned | Accepted. This was a design defect, not a risk: the only renewal path needed the thing that had expired. | 7.25 |
| 8 | Family separation is impossible for a solo owner | Accepted and treated as the most serious one, because the practical result was disabling the gate. A declared fallback with compensating controls replaces the dead end. | 7.44.1 |
| 9 | Freeze stops the orchestration loop but not the processes | Accepted. Freeze now revokes egress, then stops the process group and the cgroup, and verifies. | 7.40 |
| 10 | Version 1 to version 2 comparison table | Rejected as a change. It restates 7.45 and adds no mechanism. One useful line was kept: see 7.48.3. | none |
| 11 | Three closing questions | Answered below, with the plan changed where the answer was yes. | 7.48.2 |

#### 7.48.2 The three questions

1. **Exclusive transaction file locking in the protocol and agent crates?** Yes. The lock belongs in the agent file utility, not in the protocol: a lock cannot be held across a network message, so the agent owns the whole read-modify-write transaction. The protocol change is one field: `fs.patch` and `fs.write` carry a `lock` flag and the agent refuses a write without it when the file is larger than one chunk. Landed in 7.2.
2. **Declare container networking with `--network=none`?** Yes, as the default, plus two more controls: an in-container rule set when egress is granted, and an agent probe that tries the known alias addresses and requires a refusal. A flag alone is not a control, because the alias address differs between runtimes. Landed in 7.30.
3. **Detail the ring-buffered output storage?** Yes, as a hybrid. A pure file ring buffer makes the common case slower for no benefit. Landed in section 8.

#### 7.48.3 What the audit got right that the plan had already covered

- The credential-boundary claim in the version 2 table matches 7.45.7 and needs no change.
- The tenancy break it names, raw SQL that skips the repository layer, is already a mandatory lint test in 7.45.11.
- The repository layer must also cover the secret injector path, because a cross-user lease is the one place a credential string can leave its owner. That is the one addition kept from the table.

#### 7.48.4 Residual risk after this round

- A file lock between Aerie and a non-cooperating writer is advisory on Unix. A second writer that ignores `flock` can still change the file. The lock closes the Aerie-to-Aerie race and the common editor race, not a hostile process with the same user.
- The container probe proves the alias addresses it knows. A future runtime that publishes a different alias would pass the probe and leak. The rule set is the backstop.
- The mask covers a window's bounding box. A credential drawn outside its own window, for example in an overlay, is caught only by the scan.
- `single_family_attested` is weaker than a real independent review. It is recorded, expiring, and capped on the autonomy ladder, but it is weaker.

### 7.49 Findings from the Phase 1 build

Phase 1 is partly implemented. This section is the running record: what the code
proved, what it corrected, and what a later phase must not undo. Add a row here
when a build, a test, or a review teaches something the plan did not say.

#### 7.49.1 What the execution baseline proved

| Claim | Evidence |
|---|---|
| A refusal writes no row | `runner::tests::a_refused_job_creates_no_row` |
| A timeout kills the whole process group | `runner::tests::a_timeout_kills_the_process` kills `tail -f` |
| The stored class is the class the classifier returned | The manual run recorded `R0` for `cat` and `R2` for a delete outside the root |
| The write is atomic and the stale hash wins | `fsops::tests::a_stale_expected_hash_is_refused_and_the_file_is_untouched` |
| A symbolic link target cannot be written | `fsops::tests::a_symlink_target_is_refused` |
| The lock is released after a write | `fsops::tests::the_lock_is_released_so_a_second_writer_proceeds` |
| One token enrols one machine | `enrolment::tests::a_token_works_once` |
| A rotation invalidates the old secret | `enrolment::tests::a_rotation_replaces_the_secret` |
| An agent enrols over a socket, then reconnects with its secret | `transport::integration::an_agent_enrols_then_reconnects_with_its_secret` |
| A wrong secret is refused before a session opens | `transport::integration::a_wrong_secret_is_refused` |
| A connection with no credential never reaches the upgrade | `transport::integration::a_connection_without_a_credential_is_refused` |
| A second session replaces the first | `transport::integration::a_second_session_replaces_the_first` |
| A plaintext listener refuses a remote address | `transport::tests::a_remote_plaintext_bind_is_refused` |
| The hub records liveness from the heartbeat | The end-to-end run updated `machines.last_seen` every interval for a live session |
| A failed enrolment is reclaimed, not orphaned | `transport::integration::a_retry_reclaims_the_enrolment_instead_of_orphaning_it` |
| A reclaim rotates the secret, so the old one dies | `enrolment::tests::a_retry_reclaims_the_row_and_rotates_the_secret` |
| A machine starts `pending` and becomes `active` on its first real session | `enrolment::tests::a_new_machine_is_pending_until_it_connects` |
| An abandoned machine can be pruned | `enrolment::tests::pruning_revokes_only_a_machine_that_never_connected` |
| A queued job reaches the agent over the session | `transport::integration::a_queued_job_is_dispatched_to_the_agent` |
| Output and the exit code come back and are recorded | `transport::integration::an_output_chunk_and_an_exit_are_recorded` |
| The queue is oldest first and belongs to one machine | `jobs::tests::the_queue_is_oldest_first_and_per_machine` |
| `uname -a` runs on an enrolled machine end to end | Manual run: hub `serve`, agent `connect`, `aerie-hub run`, output in one second |
| A cancel kills the process tree | `runner::tests::a_cancel_kills_the_process` |
| A cancel reaches the agent once | `transport::integration::a_cancel_request_reaches_the_agent_once`, `jobs::tests::a_cancel_is_delivered_once_and_only_to_a_live_job` |
| The probe reports isolation, and a machine without it refuses the job | `egress::tests::the_wrapper_keeps_the_original_vector_whole` |
| A job runs isolated and still returns output | Manual run: `uname -a` through `aerie-hub run` with `egress: netns`, probe isolated |
| Two calls to one provider instance never overlap | `broker::tests::two_calls_to_one_instance_never_overlap` |
| The token bucket paces the calls | `broker::tests::the_token_bucket_paces_the_calls` |
| One slow instance does not delay another | `broker::tests::two_instances_do_not_delay_each_other` |
| A queue longer than the bound reports busy rather than waiting | `broker::tests::a_long_queue_reports_busy` |
| A quarantine refuses one instance, not the pool | `broker::tests::a_quarantined_instance_refuses_immediately` |
| A lost chunk fails the job and keeps the session | `transport::integration::a_lost_chunk_fails_the_job_without_dropping_the_session` |
| A chunk that skips a number is refused on arrival | `jobs::tests::a_gap_is_refused_on_arrival_and_reported` |
| The command line asks the listener and never touches the store | Manual run: `aerie-hub run` with the socket at `0600`, job output returned, cancel delivered |
| Two machines run their own jobs, and a queued job survives a listener restart | `transport::integration::two_machines_run_their_own_jobs_and_the_queue_survives_a_restart` |

#### 7.49.2 Corrections to this plan

Every defect the build found gets a row here, in the order it was found, even
when a later subsection tells the story in full. The table is the index; a defect
that only lives in a commit message is lost on the next clone. The questions the code
cannot settle — adversary ranking, whether a capture may exist at rest, the approval
budget, the accepted blast radius, recovery after a theft, the compliance target, the
notification channel, and where fuzzing runs — are decided in
[docs/security/threat-model.md, Decisions](../security/threat-model.md#decisions).

| # | Correction | Why | Where |
|---|---|---|---|
| 1 | A high-entropy secret is hashed with SHA-256, not Argon2id. | The asset table said "Argon2id hash" for `machine_secrets`. There is nothing to guess in 256 bits, and a memory-hard hash on every agent connect only costs the hub. | 7.2, 7.49.5, ADR 0009 |
| 2 | The runner refuses an approval class instead of recording it as `denied`. | A `denied` row and a refused call differ: the audit chain already records the attempt, and an empty table is a simpler invariant to test. | 7.2 |
| 3 | The agent writes its own machine row before its first local job. | The foreign key on `jobs.machine_id` is correct, and a manual run must work with no hub. The insert is `ON CONFLICT DO NOTHING`, so it never overwrites an enrolment. | 7.2 |
| 4 | The supervisor log goes to standard error. | A token was printed to standard output and the log line landed in the same stream, so a pipe received JSON and a token. | 7.2 |
| 5 | The agent uses `rustix`, not `libc`, for `flock` and `kill`. | The workspace forbids unsafe code. A `forbid` lint is a better control than a review comment. | 7.2 |
| 6 | A job row stores the class the classifier returned. | The first draft wrote a fixed `R0`, which would have made the audit useless. | 7.2, 8 |
| 7 | The credential is an `Authorization` header on the upgrade, and the receipt is one pre-handshake frame. | The message layer derives `Debug` and `Serialize` everywhere, so a secret in a message family would eventually reach a log. The receipt type hand-writes `Debug`. | 7.1, ADR 0010 |
| 8 | The hub enrols only after it reads `hello`. | The machine facts come from `hello`, and a token must not be spent by a client that never identifies itself. | 7.2, ADR 0010 |
| 9 | One session per machine, with a 64-entry request-identifier window. | A reconnecting agent must not wait for a timeout, and a stale session must end on its next frame. | 7.1, ADR 0010 |
| 10 | The listener refuses a non-loopback bind without an explicit flag. | A plaintext port that a default opens is a plaintext port that stays open. | 7.1 |
| 11 | A clippy allow on the upgrade callback carries a reason. | The error type size is fixed by the library, so the lint cannot be satisfied. An allow with no comment becomes a habit. | 7.1 |
| 12 | An enrolment is reclaimed by a retry, keyed on an attempt identifier that the agent stores. | The hub must commit the machine row before the agent can read the secret, so a client failure leaves a row. Deriving the attempt from the host name failed the first time: the agent read `HOSTNAME` and the test client read the kernel name, so the two did not match. A stored value is stable and survives a rename. | 7.2, 7.49.6, ADR 0011 |
| 13 | A machine starts `pending` and becomes `active` after its first real session. | Without the split, an enrolment connection looked like a live machine, and a reclaim could take a row that was in use. The enrolment connection also no longer updates `last_seen`. | 7.2, ADR 0011 |
| 14 | An abandoned enrolment can be pruned. | A token is spent at enrolment, so a client that never returns leaves a row that the fleet view would show forever. | 7.2 |
| 15 | The hub refuses an approval class before it queues the job. | The agent refuses it too, but a queued job that the agent will refuse shows up as a failed run. Fail fast keeps the transcript honest, and the agent still repeats the check. | 7.2, 7.3 |
| 16 | A dispatch that finds the job already running is not an error. | The first version ended the session on `NotFound` from `mark_running`, so any second writer dropped the connection. A session must survive a store race. | 7.1 |
| 17 | The job queue is the database, not a second channel. | One owner, one store, one write path. A job also survives a hub restart, which a manual run proved when a queued job completed after the hub was restarted. | 7.3, 7.49.7 |
| 18 | A cancel is a row and reaches the job through the session. | The command and the listener are separate processes, so a cancel cannot be a call. The listener sends one `job.cancel` per request and clears the flag, so a repeated cancel does not repeat the message. | 7.2, 7.49.8 |
| 19 | A timeout and a cancel are different statuses. | The first version recorded both as `cancelled`, which hid a hung job behind a user action. A timeout is `failed`; a cancel is `cancelled`. | 7.2, 7.49.8 |
| 20 | A cancelled job does not surface as `policy_denied`. | The command line reused the policy error for "the job ended with status cancelled", which blamed the policy for a user action. `AerieError::Cancelled` exists for this. | 7.2, 7.49.8 |
| 21 | A job runs inside a network namespace, and the probe re-execs the agent binary. | `unshare --net -- true` proves that `unshare` runs, not that the child has no route. The child has to try a real connection. | 7.16, 7.49.9 |
| 22 | The probe passes a subcommand, not a flag. | The probe sent `--egress-probe`, but the CLI declares `egress-probe` as a subcommand, so the child exited with a usage error. The probe reported "exit status 2", which a weaker check would have read as isolation. | 7.16, 7.49.9 |
| 23 | A machine that cannot isolate refuses every job. | A fallback to "run without isolation and log it" turns the control into a warning. An operator who wants that sets `egress: off` and owns the decision. | 7.16, 7.49.9 |
| 24 | The chunk counter advances even when no sink is attached. | It only advanced inside the sink branch, so a local run reported zero chunks while storing the output. A count that is sometimes right is worse than none. | 7.2, 7.49.9 |
| 25 | Output is numbered per stream, not per job. | The store refuses a chunk that skips a number, and two interleaved streams cannot promise contiguity on one counter. A job that wrote to stdout and stderr would have had a chunk refused and failed for no reason. | 7.1, 7.49.11 |
| 26 | A gap marked at arrival is consulted at exit. | A refused chunk leaves stored rows that look contiguous, so the exit check found nothing. The exit path now reads the flag as well as the rows. | 8, 7.49.11 |
| 27 | The command line talks to the listener over a Unix socket, not the database. | The first version wrote a job row straight into the shared store. That works on one host and fails the moment the command line is not on the hub, and it needs the store, which is the hub's private state. A socket at `0600` lets the operating system decide who may use it. | 7.3, 7.49.12 |
| 28 | A refusal carries its code across the channel, and the message without the prefix. | The first version rebuilt `policy_denied` from `error.to_string()`, which already starts with the prefix, so a caller saw the phrase twice. `AerieError::message` exists for this. | 7.3, 7.49.12 |
| 29 | The host name comes from the kernel, not from `HOSTNAME`. | The agent and the store read the environment variable, which a service does not set, so the fleet view showed `unknown`. An operator cannot tell two machines apart, and the enrolment attempt identifier no longer depends on it. | 7.2, 7.49.13 |
| 31 | An RPM `%files` list must match what `%install` creates. | The first RPM build failed on three directories that the file list named and the install step never made. A package that fails to build is a package nobody tested, and the failure was two lines from the spec's own `%files`. | 4.3, 7.49.15 |
| 30 | The agent has a Windows process-tree kill, and the admin helpers are gated to Unix. | The runner called `kill_group`, which existed only under `cfg(unix)`, so the agent did not compile for Windows at all. A Linux-only build and a Linux-only check hid it until the first cross-compile. The Windows path uses `taskkill /T` after a new process group; the admin channel's request handlers are `cfg(unix)` because the socket is. | 7.2, 7.49.14 |
| 32 | A second `--apply` must not create a second owner. | The first run created the store and the second run ran `store init` again, which failed with "this installation already has its owner" and stopped the install. A re-run is the normal way to add Tailscale to an existing hub. When the data directory holds `aerie.db`, the store step becomes a note and the run issues no enrolment token. | 7.9, 7.49.17 |
| 33 | `--no-tailscale` must skip the Tailscale check. | The preflight ran the check whatever the answer was, so a host with no tailnet read a warning about a certificate that the operator had already decided not to use. A warning on a path that cannot apply teaches the operator to ignore warnings. | 7.9, 7.49.17 |
| 34 | A clear that clears nothing must not report success. | `clear_hold` counted the row it updated, and the seeded hold row is always there, so a release on a running fleet said it had released a hold. A caller cannot tell a no-op from a change, which is how a script reports a stop that never happened. The update now matches only a set row. | 7.10, 7.49.18 |
| 35 | A `wss://` hub URL passed validation and could not connect. | The config refused a plaintext remote URL and accepted `wss://`, and the agent binary had no TLS stack compiled in, so the only URL that passed validation for a remote hub could never work. The feature is on, and the process installs the rustls provider at start: without one, a `wss://` dial aborts the process instead of returning an error. | 7.2, 7.49.19 |
| 36 | A remote job ignored the working directory that the hub asked for. | `aerie-hub run --cwd /etc` stored `/etc` in the row and the agent ran the process in the first allowed root, so a caller read one directory and the work happened in another. The directory now travels in `JobSpec`, the guard approves it, and the runner uses it. The guard itself was also missing: the config had `allowed_roots` and nothing enforced them. | 7.2, 7.49.20 |
| 37 | A new dependency pulled a crate with a known denial-of-service advisory. | `rcgen` for the private CA resolved `time` 0.3.45, which RUSTSEC-2026-0009 rates medium: a stack exhaustion on a crafted value. The gate runs `cargo audit`, so the build stopped before the commit rather than after a release. `time` is at 0.3.47, and the workspace minimum Rust version moved from 1.85 to 1.88 because that fix needs it. | 4.1, 7.49.21 |
| 38 | The classifier rates six attacks below what they deserve, and two of them pass. | `crates/policy/tests/malicious.rs` pins 17 samples. Six gaps are recorded there as `TODO(security)` with the argv: download and execute and base64 into a shell are R2 rather than R3, `chmod 4755`, `nsenter`, `cat /etc/shadow`, and `cat ~/.ssh/id_ed25519` are R0 or R2 where they should be R3. The last two are allowed with the baseline capability set, so the first fix is a credential path rule. | 7.5, 7.49.22 |
| 39 | The six gaps from row 38 were fixed in the classifier and the bundle. | Credential reads are R3, a download or decode piped into a shell is R3, a setuid or setgid `chmod` is R3, and `nsenter`, `unshare` against another process, and `docker run --privileged` are R3. The samples assert the new classes with no `TODO(security)` left, and `cat /etc/hostname` stays R0 so the credential rule did not swallow every read. | 7.5, 7.49.23 |
| 40 | An approval lives in the hub store and the agent checks its own store, so an approved R2 terminal cannot open on a separate machine. | The live attempt with a real pseudo-terminal reached the agent and was refused for a per-action approval that exists in the hub database. The stores are separate by design. The grant has to travel in the open request as a signed value that the agent verifies with the key it holds, and the check that reads a local approvals table has to stop being the only path. | 7.10, 7.49.24 |
| 41 | The eval harness tested a copy of the hub planner. | The hub crate was a binary with no library target, so the harness agent copied `parse`, `gate`, and `Proposal` into `crates/eval/src/planner.rs` with a note to keep the copy in step. A check that runs against a copy proves the copy, not the hub: a later change to the hub gate would leave the harness green. The reply parser and the gate moved to `crates/protocol/src/proposal.rs`, and both the hub and the harness import them, so one definition serves both. | 7.41, 7.49.25 |
| 42 | A derived signing key had a zero fallback. | `approvals::derive_signing_key` returned `[0u8; 32]` when the HKDF expand step failed, with a comment that the failure cannot happen. The failure cannot happen, and the fallback was a fixed key that anyone who reads the source knows: an impossible branch had a catastrophic answer, and the criteria module copied it. `crates/store/src/kdf.rs` now holds a one-block HKDF-Expand built on the RFC 4231-tested HMAC in the policy crate, so the derivation has no error path at all. A test proves the output is byte-identical to the `hkdf` crate, so keys derived before the change stay valid. | 7.46, 7.49.26 |
| 43 | The workflow loader picked the initial state by name order. | JSON objects carry no order after parsing, so the loader took the first state name in canonical byte order as the initial state, which made `AwaitingChecks` start before `Implementing` by accident of the alphabet. Renaming a state would have moved where every new instance starts, and nothing in the definition said so. The definition now names `initial`, and the loader refuses a name that no state uses. | 7.39, 7.49.27 |
| 44 | Entering the unknown-failure lane stopped every machine. | The lane's entry path called `fleet::set_hold`, the global hold, so one bot that reported confusion stopped dispatch on the whole fleet. The plan says the freeze stops the job, unassigns the bot, and leaves unrelated work running, and a global hold breaks the third part. Entry now holds only the machine that the case names, through `fleet::hold_machine`; a case without a machine holds nothing, and a test asserts that the global hold stays clear. | 7.40, 7.49.28 |
| 45 | The agent dropped the reason that came with a stop. | `job.cancel` carries `reason`, the agent read `job_id` only, and the value went nowhere, so a stop could not be told apart from an owner cancel. The freeze path needs exactly that difference, because an owner cancel is a kill and an unknown-failure stop is a freeze and then a kill. The reason is now part of the agent's record, and the chain is closed: the store keeps `cancel_reason` from a closed set of three codes, the hub sends the code, the agent maps it, and an `unclassified` cancel freezes the group and audits the report before the kill. | 7.40, 7.49.29 |
| 46 | A correct freeze reported itself as incomplete. | The report counted every process it could see and called the freeze done only at zero, but a freeze stops a process and keeps it alive, so a group that was correctly held reported `partial` and the stop could never satisfy its own check. The report now separates live processes from running ones: a freeze is complete when no process can run and no socket still listens, and the live count is the evidence that the process was held and not killed. | 7.40, 7.49.29 |
| 47 | A spill test failed once in ten runs and left one number and no evidence. | `a_chunk_past_the_limit_spills` read the spill file back after the write returned `Ok` and got zero bytes once, under the load of the whole-workspace test run. Nine later runs, including three of the whole store suite and two of the whole workspace, passed. The test now reads the file length before the content and asserts both, so the next failure names its own cause: a zero length means the write did not land, and a correct length with a short read means the read did. Nothing is retried and no assertion is weakened. | 7.2, 7.49.30 |
| 48 | Entering a case held the machine and left its running work running. | The lane's entry held the machine, which stops new dispatch, and did nothing about the jobs already running, so the case was frozen on paper and the bot kept working. The freeze path existed and had no reachable caller: a cancel is the only thing that reaches the agent, and no code asked for an unclassified cancel. Entry now asks the machine's running jobs to stop with the `unclassified` reason, so the agent revokes egress, stops the group, verifies the stop, and records the report before the kill. A test proves the job row carries that reason, and a second proves that a case without a machine stops nothing. | 7.40, 7.49.31 |
| 49 | The task reconciler reverted a finished task to itself. | A terminal state has no successors, so a pass that asked only "can a transition reach this state from the audited one" found `done` unreachable and rewrote `done` to `done`, which counted as a revert and wrote an audit row on every pass. The check now treats the audited state as explained, and tests cover `done`, `failed`, and `cancelled`. | 7.39, 7.49.32 |
| 50 | A plugin row held everything about a plugin except what is needed to start it. | The registry stored the manifest hash, the permissions, and the signature, and not the entry point, the capability list, or the sandbox flags, so the hub could describe an installed plugin and had no way to run it. Storing the document is also what makes a later start checkable: `plugins::manifest` re-parses it and re-verifies the hash on every read, so a hand edit of the row stops the plugin instead of launching something that was never signed. | 7.20, 7.49.33 |
| 51 | A commit that named one feature did not build on its own. | The mail and calendar slices landed in one working tree, and both write handlers into `crates/hub/src/cli.rs`. The commit that held the mail module staged that file in full, so it carried the calendar commands without the calendar module and could not compile. A history where one commit does not build is a history where a bisect finds a lie. The two slices are one commit, because a file that two features share cannot be split by file and should not be split by hunk to make a story read better. | 4.1, 7.49.34 |
| 52 | A failed submission left a `mail.sent` row in an append-only audit chain. | The send path wrote the `sent` state, the receipt, and the `mail.sent` audit row before it transmitted, and corrected the state to `refused` when the transport failed. The state could be corrected; the audit row and the receipt could not, because the chain rejects UPDATE and the receipt table rejects DELETE. So a message that never left had a permanent record saying it did. The order is now gate, transmit, then record: `ready_to_send` writes nothing, the transport runs, `mark_sent` writes on success, and `refuse` writes the failure. | 7.32, 7.49.35 |
| 53 | A browser cookie database read as R0 and the engine allowed it. | The protected path list held key files, cloud credential directories, and shell history, and no browser profile. A cookie jar is a session credential for every site the owner is signed in to, so reading it is a credential read. The list now holds the profile directories and the jar file names for the common browsers. | 7.16, 7.49.36 |
| 54 | A credential read asked for `proc.exec.write` and never for `creds.read`. | The risk class decided the capability and nothing else, so a shadow read and an ordinary read asked for the same grant. `needed_capabilities` now adds `creds.read` when any argument is a protected path and `net.egress` when the program is one that reaches the network, so a grant for ordinary execution is not also a grant for a key file or for egress. | 7.10, 7.49.36 |
| 55 | A container that mounted the host root was R2. | Only `--privileged` was R3, so `-v /:/host` passed as a destructive action rather than a critical one. A bind mount of the host root gives the same power as `--privileged` and is easier to write by accident. The classifier now reads the volume source in both spellings and treats a mount of `/`, `/etc`, `/root`, `/home`, `/var`, `/usr`, or `/boot` as R3. | 7.16, 7.49.36 |
| 56 | A single-use grant verified as many times as it was asked. | `ApprovalGrant::verify` is a pure check and holds no state, so it cannot answer "has this been used", and the invariant was left to each caller to remember. `GrantLedger::verify_once` checks and records in one call, so a caller that has no ledger of its own cannot spend a grant twice by forgetting to. | 7.10, 7.49.36 |
| 57 | The backup runbook said encryption and a signature were not implemented, and they were. | The section listed "encryption and a signature over the copy" as work for the release pipeline, while `backup` already wrote AES-256-GCM ciphertext and an Ed25519 signature and `restore` already checked both. A runbook that understates a control is worse than one that overstates it, because the operator stops asking. The section now lists what is actually missing: an off-host target, a scheduled job, and a repeatable drill. It also records the drill numbers and warns that they describe one small store. | 4.4, 7.49.37 |
| 58 | The first generated-input parser test proved nothing. | The test fed the envelope parser random bytes and mutations of a document, asserted that it never panicked, and passed, and it did so without a single accepted input. A generator that only produces refusals tests the refusal path and nothing else, and the template it mutated did not even parse, so every mutation failed for one reason. The test now asserts that both outcomes happened and builds a third shape: a well-formed document with random field values. | 3.2, 7.49.38 |
| 59 | Two documents said the doctor had no backup-drill check, and it had. | `docs/operations/backup-and-restore.md` said "until it exists, the doctor says what the last backup was and nothing about whether it restores", and `docs/operations/doctor.md` listed "nothing checks that the last backup succeeded". The doctor reads `backup::last_restore`, requires it within thirty days, and passes only with both. The same file had already understated the encryption (row 57), which makes this the second stale claim in one document about one control. Both now state what the check does and what it still cannot see. | 4.4, 7.49.39 |
| 60 | A calendar import could store the same remote event twice. | `calendar_event` had no column for the identifier a server gives an event, so the import skipped on the summary and the times. A server keeps the UID stable across a rename and a move, and the summary does not, so a renamed event imported a second time and the owner saw it twice with no way to tell which row was real. Migration 0027 adds `uid` with a unique index over `(calendar, uid)` where it is not null, and the import skips on that. | 7.32, 7.49.40 |
| 61 | The classifier fuzz target had not compiled since a context field was added. | `ClassifyContext` gained `protected_paths`, and `fuzz/fuzz_targets/classifier.rs` still built the struct without it. The fuzz crate sits outside the workspace, so `cargo clippy --workspace` never touched it and no gate step noticed. A fuzz target that does not compile is a target nobody can run, and the repository has been claiming two fuzz targets since Phase 0. `cargo check` on the crate works on the stable toolchain, so the gate now runs it, and the target gained a case that a protected path is never below R3. | 3.2, 7.49.41 |
| 62 | An approved job could never run. | The hub refused an R2 or R3 task unless an approval existed, told the operator to run `aerie-hub approve`, spent the approval with `consume_and_queue`, and queued the job. The agent then refused any risk class that needs an approval, with "this agent has no approval channel yet". The approval was spent and the work did not happen, and `JobStart` carried an `approval` field that nothing filled and nothing read. The job now carries a `Grant` over `(id, machine_id, action_hash, expiry)`, signed by the hub and verified and spent by the agent through the same check the terminal path already used, and the protocol moves to 1.1. | 7.10, 7.49.42 |
| 63 | The agent half of the capability exchange had no test, and the field it sends was described wrongly. | `hello.capabilities` was documented as "the capability names that the agent offers", which reads as the set a job will be allowed to use. It is the baseline only: the hub is the authority that adds the owner's grants in its welcome frame and never reads the field. `capabilities_from_welcome` had no test at all, so the only coverage of the exchange was on the hub side, which is the same shape as row 62. Three tests now cover the agent half against the hub's own output shape, and the field says what it is. | 7.10, 7.49.43 |
| 64 | A grant overrode a missing capability, and then the fix hid the obstacle behind the other one. | The job-grant change returned `allow` as soon as a grant verified, without consulting the decision that row 54 had just taught to require `creds.read` or `net.egress`, so an approval would have allowed a credential read on a machine with no `creds.read`. The first fix checked the capability but treated `decide`'s `ask` as a refusal, so every approved job was refused with the grant's own prompt; the check is now on `is_denied`, and a command that faces both obstacles names both, because advice that omits one sends the operator down a path that cannot succeed. | 7.10, 7.49.44 |
| 65 | Nothing said that an agent must hold the hub's `master.key` to verify a grant. | The approval key is derived from `master.key`, so the hub signs with one and the agent verifies with the other, and the two match only when the file is the same. The terminal path has depended on this since Phase 4 and the job path took it on in row 62, and no document said so: an operator copying the wrong file would see every destructive job refused with no explanation of why. §7.10 now states the derivation, the deployment rule, both failure directions, and the residual risk, and the threat model lists it with the rest. | 7.10, 7.49.45 |
| 66 | A hello could name a different machine than its credential, and nothing compared the two. | The credential names a machine and `Hello.machine_id` names a machine, and the hub read only the credential. A copy of an agent image with a duplicated `agent.json` would present one machine in the credential and another in the hello, and two hosts would share one identity and take each other's jobs. The hub now refuses a session whose two names differ, and the agent refuses a welcome that names a machine other than the one it enrolled as. | 3.2, 7.49.46 |
| 67 | An agent could write output into, and settle, another machine's job. | The hub stored a `job.output` chunk and a `job.exit` against whatever `job_id` the message named, so a machine that held a valid credential could append to another machine's job and set its exit code: a failed deployment on one host could be reported as `exited 0` on another. `jobs.machine_id` existed and nothing consulted it. `jobs::require_owner` now refuses a job that another machine owns on both paths, and a second `job.exit` for a job that already finished is dropped instead of overwriting a code that a task has already read. | 3.2, 7.49.47 |
| 68 | One machine could write into another machine's terminal and end its stream. | The live terminal map was keyed by terminal identifier alone, so a `pty.output`, `pty.error`, or `pty.closed` from any session reached the stream of whichever machine owned that identifier. The map stored the owning machine and nothing compared it. Every terminal reply is now answered only for the machine that opened the terminal. | 3.2, 7.49.47 |
| 69 | One machine could answer another machine's file request. | The waiting-request map was keyed by request identifier alone, so a `file.result` from any session resolved the request the hub had sent to a different machine — a forged read or a forged write receipt. The doc comment claimed the answer came only from the machine that was asked, and nothing checked it. The map now holds the machine and a result from any other machine is dropped. | 3.2, 7.49.48 |
| 70 | The chat page could never send an API key, so its HTTP client always failed. | Nothing called `setApiToken`, so the token was always empty and the hub refused every request from the UI with 401 while the page said "Client in use: the HTTP client". §7's own table recorded the surface as done with the transport pending. The page now asks for the hub API key when it talks to the hub, holds it in memory only, rebuilds the client, and refuses to send until it has one. | 7.49.49 |
| 71 | The Phase 4 table silently left out seven packages that Phase 4 of the plan lists. | The table showed five packages, all `done`, and the phase said `partial` with no row to explain why — while the plan's Phase 4 section also lists capture, the persistence watcher and revert, the 1Password provider and injector, the security centre UI, notification channels, policy what-if replay, and immutable audit export. None is built. The table now carries them as `pending` rows with the evidence checked, the status names the gap, and the closing claim that "every other row is done" is corrected. | 7.49.50 |
| 72 | The gate failed once on `a_wrong_secret_is_refused`, which asserts a value that another task releases. | The test asserted that the session registry was empty as soon as the rejection arrived, and the slot of the enrolment that the same test performed is released by the session task when its socket drops. Six full runs of the hub binary and two full workspace runs did not reproduce the failure, so the cause is not proven; the assertion now waits up to a second for the registry to settle instead of reading it once, which removes the hazard whether or not it was the cause. | 7.49.51 |
| 73 | The freeze test gave a signal two seconds to appear in `/proc`, and a loaded machine missed it. | `a_freeze_stops_the_group_and_a_resume_brings_it_back` waits for the stopped state with a two-second budget. Reproduced: under a full workspace run it failed with "the child is not in state T after the stop", and the same test passes alone in eight consecutive runs. The signal is delivered at once and the observation is a `/proc` read from a test thread that a parallel run can leave unscheduled. Every signal wait in the module now uses one 30-second constant, paid in full only when the signal never arrives. | 7.49.51 |
| 74 | Two security documents described an Ed25519 approval key that the build never creates. | `docs/security/approvals.md` said the hub signs a grant with its Ed25519 key and the agent verifies under a pinned key, and `docs/security/asset-protection.md` drew the key as derived from the master key and listed it as a 180-day `hub_keys` row. The live mechanism is HMAC-SHA256 over `(id, machine_id, action_hash, expiry)` under an HKDF key from `master.key`, `hub_keys` is created by migration 0001 and never written, and the approval public key the hub sends is all zeros. Both documents now describe the MAC, say the agent must hold the master key, and record that the Ed25519 type is used only by protocol messages for features this build does not have. | 7.49.52 |
| 75 | A sentence written in row 74 named an in-memory ledger as the single-use mechanism. | Row 74's replacement text said the single-use test was `GrantLedger::verify_once`, which is the in-memory set used by the Ed25519 type and is not on the live path. The live path is `record_grant` in `crates/agent/src/pty.rs`, an append-only `0600` file, which is what makes a replay fail after a restart. The document now names the file, says which ledger is not live, and points at the tests that cover it. Caught before the commit. | 7.49.52 |
| 76 | The Phase 5 table left out eight packages that Phase 5 of the plan lists. | The table showed nine built items and the phase said `started` with nothing to explain it, while the plan also lists project binding with `X-Project`, per-key model and machine scopes, the `X-Aerie-Machines` header, a per-key rate limit, usage accounting, pass-through proxy mode, the API approval flow, and client documentation. Eight `pending` rows now name each one, with the check that established it — no project column, no scope columns, `verify` returning only the user id, no `usage` object in the response, one API mode, no waiting path, and no page naming a client. | 7.49.53 |
| 77 | A job took its machine identifier from the config, so an enrolled agent had none and no approval could verify. | The terminal path used the identity that enrolment wrote to disk; the job path used `config.machine_id`, which a real `agent.json` does not contain, so the identifier was the empty string. The agent then signed nothing that matched and refused every approved job with "the approval is not signed by this hub" — a message about a key, for a value that was missing. `aerie-agent run` refused outright with "run needs a machine identifier in the config" for the same reason. The job now carries the session's identifier, `verify_grant` refuses an empty one and names it, and the local run falls back to the identity on disk. Found by the new end-to-end smoke run, not by a test. | 7.49.54 |
| 78 | `task add` could not record a command, so no task created on the command line could ever be dispatched. | The command wrote the payload `{}`, and `dispatch` refuses a task that names no argv, so the two commands that the phase table shows as done could not be used one after the other. `task add` now takes `--machine`, `--cwd`, and the command, writes the `{machine, argv, cwd}` payload that `dispatch` reads, and says on standard error when no command is given. | 7.49.55 |
| 79 | A dispatched task ran in `.`, which the agent resolved against its own directory and refused. | `queue_job` hardcoded `cwd: "."`, and `guard::check_cwd` canonicalized it, so the job's directory was wherever the daemon happened to run — here the repository root, outside the allowed roots, so every task was refused with "outside the allowed roots". The working directory now travels in the task payload, and the guard refuses a relative path and says why: a relative one means a different place on every machine. | 7.49.55 |
| 80 | `task collect` recorded a cancelled job as a failed task. | The task state came from the exit code alone, and a cancelled job has none, so every cancel produced `failed` and the difference the task state machine exists to keep was lost. `collect` now reads the job status: `exited` with code zero is `done`, `cancelled` is `cancelled`, anything else is `failed`, and the result names the status. Found by the smoke run's cancel step. | 7.49.55 |
| 81 | A job that a machine refused was reported as `failed` with no reason. | The agent answered every refusal with a `JobExit` that carried no exit code and no explanation, so the hub recorded `failed` and the reason — kill switch engaged, working directory outside the roots, policy refusal — stayed in that machine's own log. An operator at the hub saw `the job ended with status failed` for all of them. `JobExit` gained an optional `reason` (protocol 1.2), the agent fills it at every refusal, the hub records it in `jobs.failure_reason` (migration 0028), the admin channel returns it, and `aerie-hub run` prints it. | 7.49.56 |
| 82 | The file tool could not carry the file size that its own code documents. | `aerie-hub file put` sends the bytes as hex, so a request is twice the file; the admin channel's limit was 64 KiB, which refused anything above about 32 KiB with "the request is too large", while the agent's read cap was 1 MiB and the protocol's was 16 MiB. The phase table claims a 1 MiB cap. The admin limit is 4 MiB now, sized from the largest thing the channel carries, and the command refuses a file above 1 MiB with the number instead of a round trip that answers in three words. Found by a smoke step that moved 600 KiB. | 7.49.57 |
| 83 | A revoked or quarantined machine still served file requests and terminals. | The file and terminal paths resolved the machine with a lookup that read the status and ignored it, so only a *job* was refused for a machine that was not active. `machine revoke` removes the credential and leaves the open session alone, so a revoked machine went on handing over files and opening terminals until it disconnected. The paths that serve a request now require an active machine and refuse with its state; fleet operations keep the looser lookup, because an operator must be able to see and release a machine in any state. A revocation also cancels the job that machine is running — and settles the row, because a machine that has gone cannot report an exit — and asks the serving process to close the session, so the socket does not outlive the credential. The smoke step fails without the fix. | 7.49.58 |
| 84 | The gate failed once in the agent suite and the output was cut, so the failing test was never named. | The run that failed printed only its last three lines, which held the totals and not the name, and three later runs of the same suite and three runs of the whole gate passed. A failure nobody can name is a failure that gets rerun. `scripts/check.sh` now tees the test step to a file and prints the path when it fails, so the next occurrence carries its own message. The failure itself is unreproduced and is not claimed to be fixed. | 7.49.59 |
| 85 | `aerie-hub run` said a job had timed out and left it in the queue. | The wait gave up after the timeout plus thirty seconds and returned an error that read as a fact about the job. The job was still `queued`, so when the machine came back the dispatcher picked it up and the work ran with nobody waiting, no output collected, and no way for the caller to know. The deadline path now cancels the job over the admin channel and the message says whether the cancel succeeded, so a caller is never told "timed out" about work that will still run. Verified by hand against the real binaries: the run ends after 31 s, the message names the cancel, and the row is `cancelled` with a reason. | 7.49.60 |
| 86 | A cancel on a job that had not started only set a request flag. | `request_cancel_with_reason` accepted `queued` and `running` alike and set `cancel_requested`, but only a running job has a process to ask a machine to stop. A queued job kept its status, `next_queued` did not look at the flag, and the job was dispatched when the machine returned — so a cancel that answered "accepted" produced a run later. A queued job is now settled `cancelled` in the same call, with a reason, and never reaches a machine. Found by a smoke step that cancels a job while the agent is stopped and then proves the command never ran. | 7.49.61 |
| 87 | `task collect` reported a job that was waiting in the queue as `running`. | The command answered with the task state, and a task is `running` from the dispatch onwards, so a job held in the queue for an offline machine was indistinguishable from one that was executing. That is the same confusion that let row 86 hide: an operator who reads `running` does not look for a queue. An unfinished task now reports the status of its job, so `queued` and `running` are different answers; the task state still governs when the task ends. The smoke step asserts the queued answer before it cancels. | 7.49.62 |
| 88 | A task that ended `failed` recorded no reason, so every failure read the same. Row 81 taught a *job* to carry the reason it was refused, and `aerie-hub run` prints it; a task is a different record. `task collect` printed the state, the exit code, and the output tail, and the result the store kept held no reason at all. An operator saw `failed` for a policy refusal, a fleet hold, a missing machine, and a crash alike, and the one thing that would tell them apart was nowhere. | A task result carries a `reason` now, the admin answer returns it, and `task collect` prints it on its own line. Found while a smoke step tried to prove that a scheduled R2 write is refused for the approval it needs — the step could not tell one refusal from another. | 7.49.63 |
| 89 | An approved job lost the container it asked for and ran on the host instead. | `approvals::consume_and_queue` writes the job row itself, and it was not taught the two new columns, so a job that carried an approval was stored with `container = 0`. The agent then had no request to honour, and the job ran as a plain process — less isolated than the caller asked for, with nothing in the result to show the difference. Found by the manual container run: the R0 job logged "the job will run in a container" and the approved job did not, and the second one could read the host's `/etc`, which the image does not contain. The insert carries the request now, and a store test fails on the previous code. The same audit found a second path worth refusing: a working directory that holds the agent's data directory would be mounted writable into the container, so the container could read the master key and sign its own approvals; the agent refuses that directory now. | 7.49.64 |
| 90 | A task refused after its claim stayed claimed, with no job and no way to collect it. | `dispatch` claims the task and then queues the job, because the claim is what stops two dispatches racing. A refusal from the gate inside the queue step — a missing approval, a hard deny, a failed artefact check — returned an error and left the task `claimed` with no job. `task collect` then answered "has no job to collect" for ever, and a schedule that retried every second added one stranded task per second: the kept smoke directory held 16 of them after 16 seconds. Found by the smoke's scheduled-write step, which could no longer prove that an R2 run is refused for its approval. `tasks::release` puts a claimed task back to pending, `dispatch` calls it on every refusal after the claim, and the scheduler's own refusal then ends the task `failed` with the reason. A hub test fails on the previous code. | 7.49.65 |
| 91 | The audit chain failed with `database is locked` when two processes wrote at once. | `append_audit` read the chain head and then inserted, inside one deferred transaction. In WAL mode a transaction that reads first and upgrades to a write is refused the moment another writer commits in between, and the busy timeout does not retry that case — it is a snapshot conflict, not a lock wait. One writer hid it; the scheduler added a second writer inside the serving process, and the command line is a third. Found by a smoke run that failed at "the machine could not be revoked" with a storage error, and then by two more runs where a job was queued and never dispatched: those were the same failure on the dispatch write, and the caller waited for its timeout. `append_audit` takes the write lock with `BEGIN IMMEDIATE` first, so a second writer waits instead of failing. A store test spawns sixteen appends from two pools on one file and verifies one unbroken chain; it fails three runs out of three on the previous code. | 7.49.66 |
| 92 | Every documented webhook signature was refused. | The verifier reused the approval grant's HMAC helper, whose parts are joined with a NUL byte. The documentation said `HMAC(secret, "<timestamp>.<body>")`, and a shell cannot produce the NUL form, so the recipe in the docs could never authenticate. Every unit test passed because the test helper signed through the same helper, so both sides were wrong the same way. Found by driving a real `curl` request at a real listener for the first time. `hooks::sign` is its own scheme over `<timestamp>.<body>` with a dot, the tests sign through it, and a known-answer test pins the value against `openssl dgst -sha256 -hmac` so the docs and the code cannot drift again. | 7.49.67 |
| 93 | The API listener refused to start without a model provider, so a hub could not serve its webhooks. | `aerie-hub api` built the provider configuration eagerly and exited with "missing provider settings". Hooks and the user interface live on that listener and need no model, so a fleet without a provider key could not accept a single webhook. The listener now starts with no provider and `/v1/chat/completions` answers that none is configured; a hub with provider settings behaves exactly as before. Found the same way, by starting the listener in a smoke step with no provider set. | 7.49.68 |
| 94 | A machine-event trigger could not queue work: the hub context carried no data directory. | An event trigger queues through the admin socket, which lives in the data directory, and `HubContext` had the spill root but not the data directory. The first build of the feature therefore compiled only because the value was guessed from a path; the real fix is a field, set where the listener already has the path — which also means a test context can say "no directory, fire nothing" instead of reaching for a real socket. Found while wiring the session to the trigger: the function needs a path it did not have, and deriving it from `spill_root` would have been wrong the moment the two were configured apart. | 7.49.69 |
| 95 | A trigger the hub drives could still be started by a signed request. | `--on machine.online` and `--poll-url` produce triggers with no URL: nothing prints a secret for them, and the operator never has one. But `/hooks/<name>` and `/ping/<name>` resolved a trigger by name and checked only that it was enabled, so a request could start work that was meant to follow the fleet or a poll — and the identity the hub recorded would be a secret nobody was given. Both request routes refuse a trigger with `on_event` or `poll_url` set, answering `404` so a scanner learns nothing, and a test signs a request for each kind and expects the refusal. Found while reading the `trigger add` output: a connector printed a secret it should not have had one for, which raised the question of what that secret would open. | 7.49.70 |
| 96 | A key issued with the admin role could never authenticate. | `api_keys::issue_with` writes seven columns, and the admin flag was bound in the fifth position instead of the seventh, so `secret_hash` received `0` or `1` and the real hash landed in `created_at`. No test covered the round trip of `issue_with` and `verify`, so the suite stayed green. Found by creating an admin key and calling `/admin/status` with it: the answer was "the API key is not valid". A store test now issues one plain key and one admin key and verifies both, and the role has to survive the insert. | 7.49.71 |
| 97 | An agent that holds `master.key` signs an approval for any machine, and decrypts every sealed row. | The grant is an HMAC under a key derived from `master.key`, so the hub and every agent that verifies a grant must hold the same file. Verified, not inferred: a test derives the key the way `crates/agent/src/main.rs` does, signs `(id, "m-2", action_hash, expiry)` for a machine the caller is not, and the hub's own verifier accepts it. The claim in 7.10 that "a grant for one machine does not verify on another" is true only for a grant the hub signed, and the reason a stolen agent secret was thought to be bounded — per-machine scope — does not hold. The same file is the store key, so one compromised agent reads the provider keys and every sealed credential on the fleet. The fix is 7.49.72: Ed25519, with the private key only in the hub. | 7.10, 7.49.72 |
| 98 | The plan documents two approval-key controls that no code has. | 7.10 said "the installer copies the hub `master.key` to an agent ... and `aerie-agent check` reports whether the file verifies a known grant". No installer path copies the key — only `scripts/smoke.sh` does, with `cp` — and `aerie-agent check` runs the doctor over containers, images, isolation, and persistence and never opens the approval key. An operator follows the plan, gets no check, and learns the truth from a job refused on a machine they thought was ready. The text now says what exists, and 7.49.72 adds the check the Ed25519 key needs. | 7.10, 7.49.72 |
| 99 | The approval key in a welcome was all zeros, which is a valid small-order point. | The field carried `"00"` repeated 32 times and the comment said a zero key "fails closed". It does not: `VerifyingKey::from_bytes` accepts it, and the point is small-order, so a build that had trusted the field would have verified a signature anybody could produce. Nothing trusted it — the HMAC path did the work — so this was latent, and 7.49.72 is what would have made it live. The agent now refuses a key that is weak, and the hub sends no key at all rather than a decoy one; a welcome with no key pins nothing and every grant is refused. Found while pinning the real key: the first version of the pin test asserted that `00..00` is refused and failed. | 7.49.72 |
| 100 | A task that failed printed nothing, because the collected result held standard output only. | Row 88 taught a task result to carry a reason, and a reason exists only for a refusal. A job that *ran* and failed — the shape a missing program or a missing library takes — explained itself on standard error, and `task collect` kept and printed `stdout_tail` alone. The smoke run caught it as a scheduled task that ended `failed` with `exit=127` and no other word: `setpriv` had written `failed to execute ...: No such file or directory`, and nothing carried it. The result now holds `stderr_tail`, the admin answer returns it, `task collect` prints it under a `stderr:` line, and a hub test writes only to standard error and expects the text back. | 7.49.73 |
| 101 | The hub did not audit the end of a job, so nothing downstream could see one. | The agent writes `job.finished` to its own log and the hub updated the job row and logged a line, and that was all. A rule over audit actions — the thing the notification decision is built on — could therefore never fire on the most useful event there is, and an operator reading the hub's audit trail saw a job queued and started and never ended. The hub appends `job.finished` now with the status, the exit code, and the reason the machine gave, and never the argument vector; a failed append is a loud line and not a broken session. Found by writing the first rule and watching it never fire. | 7.49.74 |
| 102 | The record that the approval budget counts was written by the caller, not by the store. | `approvals::issue` signed and inserted the row, and `aerie-hub approve` appended `approval.issued` after it. The budget counts those rows, so any other caller — an admin path, the API approval flow the plan still owes, a test fixture — would issue approvals the budget never saw, and the control meant to protect the owner's attention would count one caller and not the system. The row is written inside `issue` now, next to the state it describes, and the command does not duplicate it. Found by counting the rows the budget needs and noticing the count lived one call away from the insert. | 7.49.75 |
| 103 | A kept screenshot is not encrypted, and the decision said it would be. | The retention decision was "encrypted with the store key, 24-hour expiry". After 7.49.72 an agent holds no store key: the approval key moved to the hub and with it the reason to copy `master.key` anywhere. `--keep` therefore writes a plaintext PNG with mode `0600` into a `0700` directory and prunes it after a day, and the command and the page both say so. The encrypted path is the hub's store through the file tool. Found by writing the command and looking for a key to encrypt with. | 7.12, 7.49.76 |
| 104 | A pass-through request was neither attributed to a project nor recorded. | `chat` returned `forward(...)` before it resolved `X-Project` and before it wrote the `api.request` row, so the one mode where a client brings its own tools and spends the owner's provider key left no trace and no project attribution. The key's model scope was skipped on the same path. The project is now resolved and its budget checked before either mode, the model scope applies to both, the request row is written for both, and the provider's own token count is charged to the project. Found by asking what the new project budget would count and finding that the proxy path had no place to count it. | 7.44, 7.49.77 |
| 105 | A kept screenshot was sealed with nothing, because the decision named the store key. | Row 103 recorded the plaintext deviation and named the reason: an agent holds no store key after 7.49.72. The reason was right about the store key and wrong about the conclusion, because the agent does hold a key of its own — the identity secret that authenticates the machine. A kept frame is now sealed with AES-256-GCM under an HKDF-SHA256 key derived from that secret and bound to the machine identifier, so a copied directory opens nothing and one machine's key does not open another's. `aerie-agent capture --show` opens one frame and audits `capture.exported`; a plaintext `.png` from an older build is pruned with the sealed frames and refused by name. Found by asking again which key could exist instead of which key the decision named. | 7.12, 7.49.76 |
| 106 | A capture on a Wayland session with Xwayland reported success and returned the wrong screen. | The X11 backend checked `DISPLAY`, and a Wayland compositor that runs Xwayland sets it, so the command read Xwayland's root — which holds the X11 clients only — and printed a hash for a frame that was missing every native window, with nothing in the answer to say so. The backend is now chosen by the session (`WAYLAND_DISPLAY`), a Wayland session uses the desktop portal, and a window identifier on Wayland is refused with the substitute named. Found by writing the portal backend and asking which of the two a machine that has both would take. | 7.12, 7.49.78 |
| 107 | The project said the agent cross-compiles for Windows, and the workspace does not compile on Windows. | `docs/components/agent.md` opened with "it cross-compiles for Linux, Windows, FreeBSD, and macOS", and no build had ever run on a machine that is not Linux. The first one did: sixteen errors, every one of them Unix code compiled on a platform that has no Unix — `rustix` for the invoking uid and gid in the container runtime, the Unix-only `persist` module still called by its command, `rustix` and `std::os::fd` in the injection path, the clipboard and capture fallbacks that were written but never compiled, a `Grant` that protocol 2.0 renamed, and a machine lookup gated on Unix for no reason. Each is a gate plus a message now, and the binary builds, initialises a store, and passes `doctor` on Windows 11. Found by the first acceptance run on `beast` (see row 108). | 7.31 |
| 108 | Cross-platform acceptance had no runner and no result, and the phase row said so while the code contradicted it. | `scripts/acceptance.sh` is the runner now: it names the platform, builds, runs the suite, and runs both binaries' doctor, and it names what it expects to fail where. It passes on Linux x86_64, and on Windows 11 (build 26300, cargo 1.88) the workspace builds, `store init` writes a master key and a schema at version 54, the audit chain verifies, and `doctor` reports 11 checks with none failed. FreeBSD has not run: `ics360-defender` has sshd open and this machine's key is not authorised. | 7.49.80 |
| 109 | The policy failed open on Windows: a credential read was classified R0. | `cat /home/u/.aws/credentials` is R3 on Linux and was **R0** on Windows, so the one rule that stops a job reading a cloud credential did not fire on that platform. The home-relative protected list matched on the rendered path — `to_string_lossy().contains("/.aws")` — and Windows renders a path with backslashes, so the needle was never there. The match walks components now, which does not depend on the separator, and it is stricter: `.awsX` is no longer a match for `.aws`. Found by the first suite run on `beast`, as the last of eighteen failures, and the only one that was a defect rather than a fixture. | 7.14, 7.49.80 |
| 110 | The fuzz build directory was committed, so every gate run dirtied the tree and the repository carried 693 MB of build output. | `.gitignore` ignored `/target/`, which matches the root target directory only, so `fuzz/target` — written by the `fuzz-target-check` step of `scripts/check.sh` — was added by the first `git add -A` after the fuzz crate existed and stayed tracked: 1404 files, 693 MB, rewritten by every gate run. The rule is `/fuzz/target/` now, the directory is untracked, and the suite's own output cannot make the tree dirty. | 7.49.81 |
| 111 | The Postgres plan named a pool swap, and a pool swap would not have worked: `sqlx::Any` translates neither placeholders nor types. | ADR 0014 said `SqlitePool` becomes `AnyPool` and the store's SQL is written in the common subset, which reads as a mechanical change. Measured against PostgreSQL 16 with `sqlx` 0.8.6 before touching the store: the driver sends the statement unchanged, so `SELECT CAST(? AS BIGINT)` is a syntax error at the server — all 356 SQL literals holding a `?`, in 47 files, have to become `$1`, `$2`, …; and the driver decodes only nine types, so `SELECT now()` fails at the client with *the Any driver does not support the Postgres type PgTimestamptz*. `$1` binds correctly in both dialects, including twice, and `LIMIT $1`/`OFFSET $1` need no cast, so one code path is still the right answer — but the Postgres schema has to stay in `TEXT`/`INTEGER`/`REAL`/`BLOB`, which the existing SQLite schema already is. `scripts/sql-placeholders.py` counts what is left and can fail the build on any, and the ADR now carries the measurements. | 7.31, 7.49.82 |
| 112 | A flag column read as a Rust `bool` works only on SQLite, and five tests were the proof. | `Plugin::enabled` and `Tool::enabled` were read with `row.try_get("enabled")`, which is correct against SQLite alone: the column is `INTEGER` and the driver converts. Through the shared layer it fails, *mismatched types; Rust type `bool` is not compatible with SQL type `BIGINT`*, and it would fail the same way against PostgreSQL whatever the column was declared as — the shared layer has no boolean it can decode from an integer. Every other flag in the store already compared an `i64` to zero, so the two plugin readers were the whole of it. They use one `read_flag` helper now, which is the only place a flag column is turned into a `bool`. Found by the first run of the suite after the pool swap: 345 passed and the five plugin tests failed on the first row they read. | 7.31, 7.49.83 |
| 113 | Four inserts would have returned no identifier, because the shared layer drops the last inserted row identifier. | `enrol_tpm`, `enrol_recovery`, `enrol_keystore`, and the passkey enrolment each inserted a key envelope and returned `result.last_insert_rowid()`. That method belongs to the SQLite driver; the shared result type carries `last_insert_id`, and the SQLite driver maps every result with `last_insert_id: None`, so the four functions would have reported no identifier and nothing would have noticed — the value is an `i64` that callers store, not one they check. They use `INSERT … RETURNING id` and fetch a scalar now, which is one statement that both dialects run and does not depend on which connection wrote the row. Found by reading the driver's result mapping after the swap compiled cleanly. | 7.31, 7.49.83 |
| 114 | The pool swap dropped the drive letter from a Windows database path, and the hub could not open its store. | `Store::open` built `sqlite://{path}`. The SQLite driver used to strip the prefix and treat the rest as a filename, so `sqlite://C:\Users\rmarr\aerie.db` was the file `C:\Users\rmarr\aerie.db`. The shared options parse the URL with `url::Url` first, and for a non-special scheme `C:` is an authority: the URL became host `c` with the path `/Users/rmarr/aerie.db`, the driver opened a relative path, and thirty hub tests — every one that opens a file store — failed with *unable to open database file*. The path is percent-encoded after the scheme now, which leaves it opaque through the round trip on both platforms, and a test parses a Windows path back out through the driver's own decoder, so it runs on Linux. Found by the first suite run on `beast` after the swap, which had been green on Linux. | 7.31, 7.49.83 |
| 115 | The plan for failover named a table and a lock that the shared layer cannot express. | ADR 0014 said a new `hub_lease` table, taken with `SELECT … FOR UPDATE SKIP LOCKED`. `sqlx::Any` has no such clause to give: SQLite has no row lock, and a statement that works on one dialect and not the other is exactly what stage 2 spent a day removing. The `leases` table already held a holder and an expiry — a holder renews, an expiry frees the row — so the hub lease is a row named `hub` in it and the only column needed was `epoch`. It is taken with one `INSERT … ON CONFLICT DO UPDATE … WHERE expires_at <= $4 RETURNING epoch`, which is atomic in both dialects and returns the term, so a takeover is visible where it happens. `scripts/failover-check.sh` runs the real binaries: a second hub is refused, a standby takes the term fourteen seconds after the leader is killed, and a clean `SIGTERM` hands it over in under a second. Found by writing the SQL the ADR asked for and finding no way to write it. | 7.31, 7.49.85 |
| 116 | The first command on a PostgreSQL store failed: `BEGIN IMMEDIATE` is SQLite's spelling of a lock. | The audit chain reads the last row and then inserts the next, so it takes the write lock before it reads; on SQLite that is `BEGIN IMMEDIATE`, because a deferred transaction that upgrades on the insert is refused with *database is locked*. PostgreSQL has no such statement — `store init` on a real server answered *syntax error at or near "IMMEDIATE"* — so the lock is now chosen by dialect: `BEGIN IMMEDIATE` on SQLite, and `pg_advisory_xact_lock` on PostgreSQL, which is the same guarantee taken for the transaction and released at the commit. Found by running the hub against PostgreSQL 16 for the first time. | 7.31, 7.49.86 |
| 117 | Every job on a PostgreSQL store finished `failed` with exit code zero, because a byte total came back as a `numeric`. | `append_output` asks for `COALESCE(SUM(data_len), 0)` to know how much of a stream is inline. PostgreSQL's `sum` over a `BIGINT` returns `numeric` whatever the column type, and the shared layer decodes nine types and not that one, so the query failed at the client with *Any driver does not support the Postgres type PgTypeInfo(Numeric)*. The chunk was refused as a gap, the job was marked incomplete, and the status became `failed` for a command that had exited zero. The total is cast to `BIGINT` in the SQL, which SQLite accepts as well. Found by the first smoke run against PostgreSQL, which reached the job and reported `exit_code: Some(0)` with `output_gap: true`. | 7.31, 7.49.86 |
| 118 | A project's daily budget never counted on PostgreSQL, because the upsert that adds to it is ambiguous there. | `record_spend` wrote `ON CONFLICT (project_id, day) DO UPDATE SET calls = calls + excluded.calls`. On SQLite only the target row is in scope and the statement means what it looks like; PostgreSQL has both rows in scope and refuses it with *column reference "calls" is ambiguous*, so every spend was lost. The API logged the failure and answered normally, which is the documented behaviour for a lost count — so the second request of the day reached the provider instead of being refused with 402, and the smoke run stopped at step 66 of 71. The statement qualifies the target row now (`project_usage.calls + excluded.calls`), which both servers accept, and a Postgres-gated test accumulates twice and reads two calls and a hundred tokens back. Found by reading the row the budget step expected and finding the table empty. | 7.31, 7.49.86 |
| 119 | The hub stopped handling Ctrl-C, and the interactive terminal stopped printing. | The hub lease needs a hub that is asked to stop to hand the lease over, so `serve` spawned a task waiting on `SIGTERM` **and** `ctrl_c()`. With that task in place, `scripts/smoke.sh` failed at *an R0 terminal with no approval opens and prints*: `aerie-hub pty` produced no output and no error, on three consecutive runs, while the same script passed on the commit before the lease. Bisected by disabling the task (green) and then by narrowing it to `SIGTERM` alone (green), which puts the interrupt handler in this process at the centre of it. The mechanism is not established: a `SIGINT` disposition does not cross `exec`, and nothing in the script sends an interrupt. The interrupt is therefore no longer handled — `SIGTERM` still hands the lease over at once, and a Ctrl-C stops the hub as it stops any process, with the expiry covering the handover in fifteen seconds. Windows loses the clean handover with it. Found by the gate, and left as a smaller behaviour rather than an unexplained one. | 7.31, 7.49.87 |
| 120 | The agent hashed its own binary after the welcome, so a session died of silence before the first job. | Every session began by hashing `aerie-agent` — 213 MB in a debug build — and the hash was computed *after* the welcome was read and before the read loop started. On this machine the first read took **18.5 s** from a cold page cache, so no heartbeat left the agent for eighteen seconds, and the hub closes a session that goes quiet for fifteen. The agent reconnected, the queued job was dispatched to the session that had just died, and `scripts/smoke.sh` failed at its first job with the job never finishing. Measured with a temporary probe after two wrong guesses (`self_hash` was assumed cheap, then the pragma hook was suspected). The read now starts before the socket is opened and runs on a blocking thread, once per process, and a session never waits for it: a heartbeat carries an empty hash until the read finishes, which `on_heartbeat` already accepted and did not record. Three consecutive smoke runs are green. Found by the gate, after it had been green on the same binaries. | 7.31, 7.49.88 |
| 121 | The freeze test still flaked: the kernel event was reliable and the `/proc` read after it was not. | Row 110's fix replaced a `/proc` poll with `waitpid(WUNTRACED)`, which is the event and cannot be missed. The test then asserted that `/proc` reported `T` on the next tick, and a process that was in an uninterruptible read is reported `D` until it reaches the stop — so the assertion failed with *the kernel never reported the child stopped: /proc says Some('D')* while the kernel had, in fact, reported exactly that. The read is polled for the state with the same bounded limit now: the event proves the stop will happen, and the poll only has to catch up. Found by the gate, on a run that had a PostgreSQL check and two smoke runs beside it. | 7.31, 7.49.90 |
| 122 | FreeBSD was carried as "not yet run", and the machine it was to run on cannot link a binary. | The cross-platform row said FreeBSD had not run because the appliance refused the key, and then because a C compiler was missing. Measured on `ics360-defender` (FreeBSD 14.0-CURRENT): `cc`, `clang`, `gcc` **and `/usr/bin/ld`** are all absent, the only package repository is the vendor's and its metadata cannot be fetched (`pkg+:// implies SRV mirror type`), and the official `FreeBSD` repo is disabled. A missing C compiler is survivable for pure-Rust crates; a missing linker is not, because `rustc` drives `cc` and, with no `ld`, nothing links at all. The platform is therefore recorded as **unproven** rather than pending, with the evidence, and the routes that would prove it — a stock 14.x VM, or a stock install with a toolchain — are named. Found by trying to make the build work instead of assuming the last blocker was the only one. | 7.31, 7.49.92 |
| 123 | Most of the command line wrote audit rows that named nobody. | 36 of the 59 `append_audit` call sites in the hub's command line passed an actor and 23 passed `None`, so `machine token`, `policy …`, `trigger …`, `schedule …`, `plugin …` and the rest recorded what happened and not who did it — a chain that answers "what" and cannot answer "who", now that several accounts can run it. The acting account is resolved once after the store opens and kept in one slot, and those 23 sites read it, so the fix is one line per call rather than a user identifier threaded through fifty functions. A named account that does not exist fails before the command writes anything: measured, an `--as ghost` run leaves the audit count unchanged. The bootstrap rows name the account they create, because that is the only actor there is. Found by counting the call sites after row `--as` landed and finding two thirds of them already answered. | 7.31, 7.49.93 |
| 124 | A desktop image that does not serve RFB on 5900 makes the agent publish a port that accepts a connection and then says nothing. | The agent maps `127.0.0.1:<5900 + display>` and passes `-e DISPLAY=<display>`, which assumes the image's VNC server uses that port and honours that display. `consol/debian-xfce-vnc` does neither: it serves display `:1` on port 5901. The container starts, podman's port proxy opens the published port, a TCP connect succeeds, and the first read returns nothing — so an operator sees \"started\" and a dead stream with no error. Found by running a real container for the first time (`scripts/desktop-e2e.sh`): the greeting was `b''` on every retry for three minutes. The contract is now written in ADR 0015, the script names it when it fails, and the route is unchanged. Found by the end-to-end test that had been missing. | 7.31, 7.49.100 |
| 125 | The desktop container copied the job container's uid mapping, and a real desktop image exited before it listened. | `desktop_start_command` passed `--userns=keep-id` (podman) or `--user <uid>:<gid>` (docker) for the same reason a job container does: files the job writes stay owned by the agent's user. A desktop image runs an init inside its own container — supervisord, a window manager, an X server — and needs the root it was built with. With keep-id the container started and exited within ten seconds, so the published port refused every connection. Neither flag is passed now. The isolation boundary for a desktop is the container, not a uid mapping. Found by isolating it: the same image answered `RFB 003.008` when run plainly, and died when run with keep-id. | 7.31, 7.49.101 |
| 126 | `aerie-hub api` cannot serve a desktop stream, because the session map lives in the process that runs `serve`. | `GET /admin/desktop/<session>` called `transport::desktop_open`, which reached `send_to_machine`, which read the `OnceLock` map that only the agent session loop of the `serve` process fills. In the `api` process that map is empty, so every stream was refused with `not found: the machine … has no open session`. The four route tests passed because they build a context inside one process and cannot see a process boundary. `serve` now takes `--api-bind` and `--allow-origin` and starts the API listener in its own process beside the scheduler and the notifier, and aborts it on exit in the same way. The route and the sessions now share a map. `api` stays, and its doc comment says a desktop stream needs `serve --api-bind`. The first run that reached the agent found a second fault in the same path: the container port proxy accepts a connection before the VNC server listens, so the agent's connect succeeded and the first read returned end of file, and the stream closed. The agent now peeks for the server's first byte before it accepts the connection, and `scripts/desktop-e2e.sh` delivers `RFB 003.008` through the route. | 7.31, 7.49.102 |
| 127 | The identity check failed on a clone that had merely fetched a pull request. | `check-identity.sh` scanned `git log --branches --remotes`, which reads every ref in the clone. A contributor's pull-request branch is fetched into `refs/remotes`, so the first time this clone looked at one, the gate failed with `jesse@glacken.us` — an email that has never been in this project's history and never will be unless that pull request lands. The check reads `HEAD` now: the rule is about the commits being merged, and a fetched branch is not history. Scoping it this way also keeps the rule sharp for its real case, because a branch that carries a foreign identity fails as soon as it is checked out. Found by the gate, immediately after fetching a pull request to review it. | 7.31, 7.49.103 |
| 128 | The browser client could not open a stream at all: it offered one subprotocol and the hub echoed another. | The page offered `aerie.desktop.<ticket>` and the hub replies with the bare `aerie.desktop`, which is deliberate — the response header is logged by proxies, so the ticket must not be in it. A browser rejects an upgrade whose selected subprotocol it did not offer, and the stdlib Python client did not, which is why the route tests and the first end-to-end script both passed. `session.ts` now offers both names; the ticket is still never echoed. Verified against Chromium directly: ticket only is refused, both is accepted with `aerie.desktop`. Found by the first headless-browser run (row 130). | 7.31, 7.49.104 |
| 129 | A view-only desktop could not be viewed, because the RFB handshake needs client frames. | `desktop_input` was refused for a read-only session, and the agent treated every client frame as input. An RFB client must answer the server's version, choose a security type, send its shared-desktop flag, and then send `SetPixelFormat`, `SetEncodings`, and `FramebufferUpdateRequest` — only after that does the server send a pixel — so a view-only session received nothing at all: the mode that exists to make watching safe was a mode in which nothing could be watched. The agent now reads the client stream and decides per message: the three handshake writes and the three control types are relayed, `KeyEvent`, `PointerEvent`, and `ClientCutText` are refused, and a message type it cannot measure breaks the session for good, because a stream whose boundaries are lost could hide a key event after one unknown byte. Two end-to-end proofs: the hub route delivers a full 1024x768 update (3,145,744 bytes) on a session the agent opened `read_only: true` while refusing a key event sent in the same stream, and a headless Chromium on the same kind of session drew 138,341 distinct colours. The first attempt also hung, because a client must echo the version before the server sends its security types — a step the old client skipped because it never had to finish a handshake. | 7.31, 7.49.104, 7.49.107 |
| 130 | The identity rule could not survive a second author, and would have failed the gate on the first merged contribution. | `check-identity.sh` allowed exactly one address, so the first commits by a team member would have failed the gate on `main` — and the two ways around that were both wrong: squash-merging the change under the project identity misattributes authorship, and asking the contributor to commit as somebody else is a fake. The rule is an allow list with names in it now: the project identity plus `AERIE_CONTRIBUTOR_EMAILS`, which names contributors when their first change is accepted. An unknown address still fails, so the check keeps the power it had. `CONTRIBUTING.md` carries the rule and the reason. Found while resolving the first pull request from a second person. | 7.31, 7.49.105 |
| 131 | The identity check failed on the merge commit that closed the first pull request. | `git log HEAD` scans every commit, and a hosting service writes a merge commit under its own identity, so `noreply@github.com` appeared the moment the first pull request was merged and the gate on `main` went red. The merge commit is not a person's work: it has two parents, and it introduces no content of its own beyond conflict resolution. The rule now accepts the host's merge identity **for a merge commit only** (`--merges`, which by definition means two or more parents) and holds every non-merge commit — including a squash merge — to the named-person rule. Proven both ways: with the host identity removed the check names `noreply@github.com`, and with the contributor removed it names `jesse@glacken.us`. | 7.31, 7.49.106 |
| 132 | The two frozen-group tests failed about one run in three, on a `/proc` read rather than on the product. | After a run of the desktop work, the agent suite failed `the_egress_revoke_runs_before_the_stop` with `/proc says Some('D') after the stop`, then passed alone and in six parallel targeted runs — and a later full run failed it again, plus `a_missing_cgroup_file_still_freezes_the_group`. The cause is a question asked of the wrong source: `waitpid(WUNTRACED)` had already reported the stop, and the test then polled `/proc/<pid>/stat` for `T` for thirty seconds while the task sat in an uninterruptible wait, which container load makes common. The wait now returns what the kernel reported, because that is the authoritative statement that the stop happened, and the third test uses the same wait instead of polling `/proc` on its own. Three full runs of 266 tests pass afterwards. | 7.31, 7.49.108 |
| 133 | The lease had an epoch and nothing wrote it down, so two hubs could not be told apart after the fact. | ADR 0014 says every row a hub writes carries the term it acted under and that `audit_events` gains a `hub_id`; the counter existed and no row named it. `crates/store/src/term.rs` is the term of the process: `serve` sets it after the lease is taken and before the listener binds, and clears it when the term ends. `audit_events` gains `hub_id`, `epoch`, and `format`, and `jobs` gains `epoch`, stamped when the job is recorded. The term is inside the hash, so `format` says which hash a row carries — a row from before the columns hashes without them and still verifies, and a row that names a term cannot have that term changed without breaking the chain, which is measured by an `UPDATE` that makes `verify` name the row. A writer with no term writes `NULL`: the command line and the standalone `api` listener own no term, and saying so is more useful than inventing one. | 7.31, 7.49.109 |
| 134 | `next_queued` says "oldest" and does not order two jobs queued in the same second. | The order is `created_at, id`, and `created_at` is whole seconds, so the tie-break is a random UUID: two jobs queued in the same second come out in an arbitrary order. A test written during the term work assumed first-in-first-out and failed under the full suite while passing alone, which is how the assumption was found — the test was the thing that was wrong, and the doc comment was the thing that invited it. Nothing in the product depends on the order of two jobs queued in the same second, so the fix is two sentences on the function and a test that reads the columns per job instead of through the queue. An ordered queue would need a sequence column, and that is a change to make when something needs it. | 7.31, 7.49.110 |
| 135 | A job that daemonised left a process the agent never saw. | `kill_orphans` killed the members of the job's process group after the leader exited, which covers a background child and does not cover a daemon: a double fork with `setsid` leaves the group, the parent dies, and the process is reparented to init. Invariant 11 says a job cannot leave a process running, and the control did not exist. The agent now declares itself a child subreaper — an orphaned descendant is handed to it instead of to init — and records each job leader it spawns, so a direct child that no spawn accounts for is a daemon. Two filters, both needed: the registry excludes job leaders, and the process-group test (`pgid == pid`, which is what `setsid` makes) excludes the container runtime the agent starts for a desktop. A killed daemon is reaped, because the subreaper is its parent. Proven in three places: the group scan finds nothing after a `setsid` child while the daemon scan finds it, a recorded child is not a daemon, and a job that leaves one produces a `job.daemons_killed` row and nothing with its command line is running afterwards. | 7.31, 7.49.111 |
| 136 | A job that left a process holding its output never finished. | The runner read the job's output until end of file and only then waited for the leader, so a daemon that inherited the pipe — the same `setsid` case — kept it open, and the job appeared to hang until the daemon exited or the timeout fired. Measured at 30 s of test time for a job whose own work took milliseconds. The streams now get a two-second grace after the leader exits and are then abandoned, and the abandonment is recorded as `job.output_abandoned`, so a truncated stream is a fact in the audit chain rather than a silence. | 7.31, 7.49.111 |
| 137 | A split deployment could not stream a desktop, because the session map is process-local. | `GET /admin/desktop/<session>` called `transport::desktop_open`, which reads the map that only the agent session loop of the `serve` process fills, so an `aerie-hub api` beside a server answered `not found`. The workaround was `serve --api-bind`, which puts the listener in that process — fine for one machine and wrong for a deployment that splits the interface from the agents. The admin channel now carries the stream: `Request::DesktopOpen` answers with `DesktopEvent` lines and takes `DesktopControl` lines on the same connection, the same shape the terminal already uses, and the route tries the local session first and falls back to the relay only when the map has nothing and a listener is there to take it. Proven by running the whole desktop check with the API listener in its own process: a 1024x768 update of 3,145,744 bytes arrived through the relay, and a key event on the view-only session was still refused. | 7.31, 7.49.112 |
| 138 | A paste was written into the VNC stream as raw text, and the browser had no way to send one. | `on_desktop_clipboard` took the text and wrote its bytes to the desktop stream. The stream is RFB, so a paste is a `ClientCutText` message — a type byte, three bytes of padding, a length, and Latin-1 text — and raw text corrupts the connection from that byte onwards. Nothing caught it because nothing could send a paste: the hub recorded a `desktop.clipboard` transfer and no route ever produced one. The agent now encodes the message and sends it through the input path, so `ClientCutText` is refused on a view-only session like the input it is; text outside Latin-1 and text over 64 KiB are refused with the reason recorded; and the browser sends a paste as a JSON control frame on the desktop socket, which is the only place a control message can live beside opaque RFB bytes. The panel offers the control only when view only is off, and a test proves the button is absent in the default mode and that the text reaches the session in the other. | 7.31, 7.49.113 |
| 139 | Teams existed as a design and not as a store, so nothing could hold a role or a visibility level. | §7.45 and Phase 13 describe teams, roles as data, role bindings, and visibility levels, and none of it existed: version 1 had one owner and one scope, and `conversations` carried neither a team nor a level. Migration `0062` adds `teams`, `team_members`, `roles`, and `role_bindings`, a `team_id` and a `visibility` on `projects` and `conversations`, and seeds the seven built-in roles as rows rather than as a `match` arm, because a role the accountable person cannot review is a rule hidden in code. `crates/store/src/teams.rs` is the store: a role grants nothing without a binding, a binding grants only on its scope and only while it has not expired and its member is active, a team keeps at least one owner, and `conversations_visible_to` is the single place that decides who reads a conversation — the owner, or an active member of a team the row is shared with, and never a `team_owner` reading another person's private row. Nine tests cover those rules. Not built yet: the UI, invitations, grants, review processes, and federation. | 7.45, 7.49.114 |
| 140 | The term tests raced because the term is one slot per process. | `term::set` is a process-wide slot, and a test binary runs its tests at once, so an audit test that set a term and then appended a row could lose the term to another test clearing it in between — observed as `a row claimed format 2 and named no hub` passing alone and failing in the full suite. A test lock cannot close the gap, because the gap contains an `await` and a `std` mutex may not be held across one. `append_audit` and `create_job` now take the term through a private helper that names it, the public functions read the slot and pass it on, and the tests say which term they mean. The slot keeps exactly one caller in production and none in a test. | 7.31, 7.49.114 |
| 141 | A team could be created and nobody could join it except by editing the database. | The first slice gave a team members, roles, and bindings and no way in: `add_member` and `bind` are store functions, and there was no invitation, so a second person joined by SQL or not at all. Migration `0063` adds `invitations` — a single-use token, stored as a SHA-256 and printed once, with a role, a scope, an optional account, and a lifetime between an hour and a fortnight — and `teams::invite\|accept\|revoke` write the member, the binding, and the spent token together, so an invitation cannot produce a member who holds nothing. Accepting reuses an existing membership instead of duplicating it, and reactivates a suspended one, because accepting is the person saying yes. `aerie-hub team create\|list\|invite\|accept\|invitations\|revoke` is the surface, the smoke run creates a team, invites, accepts once, and proves the export holds no working token. | 7.45, 7.49.115 |
| 149 | A team could be created, joined, and inspected only from a terminal. | The store was complete enough to be useful and there was no way to *see* it: `teams`, members, roles, and invitations existed, and the only reader was `aerie-hub team`. `GET /admin/teams` now returns every live team with its members, its invitations, and its roles, and `ui/src/views/TeamsView.vue` is a read-only page over it — a membership state as a chip, an invitation by state and expiry, a role by name, source, and permissions. The route carries no token and no token hash, and the test asserts both by searching the response body: a page that could show a token would be a page that had stored one. The page also has no conversation list, which is the other half of the same rule — who reads a conversation is decided in the store by `conversations_visible_to` and not by a template. | 7.45, 9, 7.49.121 |
| 150 | `main` did not pass its own gate on the pinned toolchain: three lints in code nobody had changed. | The toolchain is pinned to 1.99.1 so a new lint cannot fail the gate on a day nobody edited the code, and `crates/agent/src/capture.rs` fails it anyway: `chunks_exact(4)` and `chunks_exact(3)` are now `as_chunks::<4>()` and `as_chunks::<3>()`, in the BGRX and RGB conversion and in the window-capture test. Found by pulling seven commits and running the gate before writing anything, which is the order that matters: a red gate on `main` is indistinguishable from a red gate caused by the next change. | 7.31, 7.49.122 |
| 142 | The security centre showed the fleet and nothing that needed a person: no alerts, no pause, no hold, no process or egress view, and no integrity status. | Phase 4's work package lists the security centre as alerts, global pause, per-machine kill switch, process monitor, egress monitor, and integrity status; the page read `/admin/*` and drew status, machines, jobs, and audit only. `ui/src/security/alerts.ts` now derives the alerts from the four reads in one function â€” the fleet hold, a quarantined machine, a held machine, an active machine with no integrity baseline, a refused job, and the running count â€” and the view draws them in severity order, a global-pause card, a per-machine hold and integrity column, a process monitor, and an egress monitor grouped by the job's network policy. The admin route answers the two new facts as reads: `/admin/machines` carries `held` and `integrity`, and `/admin/jobs` carries `network_policy`. Nothing gained a write route, 12 UI tests and 2 hub route tests cover it, and the page still says a stop stays on the command line. | 7.45, 7.49.116 |
| 143 | The hub did not compile on Windows after the desktop relay landed, because the relay type is Unix-only and the route named it everywhere. | `admin::DesktopConnection` and `desktop_session` were `#[cfg(unix)]`, and `api::Desktop::Relayed` and its match arms were not, so `cargo check -p aerie-hub` on Windows failed with `cannot find type DesktopConnection in this scope` twice. The type and the function now exist on both hosts, the function refusing on the one without a Unix socket, so the route has one shape to compile against and the relay remains closed where it cannot work. The change is a `cfg` pair and a doc comment; the Linux path is unchanged. | 7.49.117 |
| 144 | The gate failed on the current stable toolchain, on code nobody had changed. | With Rust 1.99, `cargo clippy --workspace --all-targets` stopped on three lints the tree predates: `chunks_exact_to_as_chunks` in `crates/core/src/hash.rs` and `crates/agent/src/capture.rs`, and `needless_return` in the two non-Unix `cfg` blocks of `crates/hub/src/admin.rs`. The chunks now use `as_chunks::<2>().0`, which is stable since 1.88 and is the form the lint asks for, and the two blocks end in their value. `rust-toolchain.toml` now pins `1.99.1` instead of floating `stable`, so a future release cannot fail the gate on a day nobody touched the code; the bump is deliberate and runs the gate. | 7.49.117 |
| 145 | Two capture tests failed on Windows because their helper ran `touch`. | `filetime_set` in `crates/agent/src/capture.rs` shelled out to `touch -d @<seconds>`, which Windows does not have, so `an_old_frame_is_pruned` and `a_quarantined_frame_has_minutes_and_a_kept_one_has_a_day` failed on that host and the Windows suite could not be trusted. The helper now opens the file and calls `File::set_modified`, which is the standard library call and works on both platforms; both tests pass on Windows. | 7.49.117 |
| 146 | The product had no way to resolve a secret from a backend, and the provider design was a paragraph. | §7.21 listed `1password`, `vault`, the cloud managers, `local_file`, and `env`, and the build had none of them: the injector could hand over a value a caller already held, and nothing could turn `secret://<provider>/<path>` into one. Migration `0064` adds `secret_providers` and `secret_provider_health`; `crates/store/src/secrets.rs` holds the record, the closed kind set, the reference parser, the allowlist rule, the health history, and the audit of every change; `crates/hub/src/secrets.rs` is the one resolver, with the age and `local_file` backends, a per-provider and per-path minute budget, and refusal reasons that name the rule. `aerie-hub secret add\|list\|enable\|disable\|check\|resolve` is the surface, and `resolve` prints the size and never the value. 14 store tests, 8 resolver tests, and a run that added a provider, resolved 7 bytes, refused an unlisted path, checked, disabled, and showed the export holds no plaintext. The network backends refuse by name until they are built. | 7.21, 7.49.118 |
| 147 | The hub's debug binary overflowed its stack on Windows before it parsed anything, so every command failed there. | `aerie-hub.exe --version` panicked with "thread 'main' has overflowed its stack" on Windows, and `--help`, `machine --help`, and every subcommand did the same, while the release build worked. The crash was at the top of `main`, before a subcommand ran: the clap command tree for this binary does not fit the 1 MB Windows main-thread stack in a debug build. `main` now spawns one named thread with a stated 16 MiB stack and runs the parser and the command there, so the size is ours rather than the platform's, and a panic in the command still becomes a failed exit code. Proved on the debug binary: `--version`, `--help`, and a full `store init` → `secret add` → `secret resolve` run all answer on Windows. 339 hub tests, clippy, and fmt pass. | 7.49.119 |
| 148 | The first open-source network provider was a stored record that refused every reference, so the free path was a local file only. | ADR 0016 puts Vault/OpenBao KV v2 third, and the resolver refused it with `not built`. `crates/hub/src/http.rs` is now the one transport for a security-sensitive read: a loopback host is plaintext, a remote host is TLS with the public roots, a remote plaintext target cannot be expressed, and the response has a cap, a line cap, a timeout, and chunked framing. `crates/hub/src/vault.rs` reads KV v2 at `/v1/<mount>/data/<path>` with the token in `X-Vault-Token`, parses `<mount>/<path>#<field>` because KV v2 returns an object, refuses a non-string field, and reports 403, 404, and 5xx with the status and the server's message. Health is `/v1/sys/health`, with active and standby both healthy. 6 module tests over a real loopback server, and a live run that resolved a 7-byte field and reported health `ok`. | 7.21, 7.49.120 |
| 151 | `cargo audit` failed on `main` on a crate no Aerie code calls, and the only fix was a new major of a dependency the crypto library does not accept. | RUSTSEC-2026-0387 is a timing-variability advisory in `crypto-bigint` 0.5.5, and 0.5.5 arrives through `age 0.12.1`'s default features: `p256 0.13` and `hpke` build `elliptic-curve 0.13`, which uses it. No patched 0.5.x exists; the fix is `crypto-bigint` 0.7.6, which needs `elliptic-curve` 0.14 and so a `p256` 0.14 that `age` does not yet accept, and `age` 0.12.1 is the newest release. The honest choice was an exception with a reason, not a silent pin. Aerie calls only `age::x25519`, in `crates/hub/src/secrets.rs`, and it decrypts with an X25519 identity, so a file carrying a p256 or HPKE stanza has no matching identity and is refused before any p256 arithmetic runs: the advisory is linked and unreachable. `.cargo/audit.toml` and `deny.toml` now ignore it with that note and with the removal trigger, which is `age` accepting `p256` 0.14 or newer. The other ignored advisory, RUSTSEC-2023-0071, is ignored for a different reason and says so: `rsa` is not in any binary at all. | 7.49.123 |
| 152 | The gate failed on the placeholder check because a refusal message held the word "with". | `scripts/sql-placeholders.py` keeps every string literal that looks like SQL in order to fail on a `?` placeholder, and it decides "looks like SQL" with a search for `WITH`, `SELECT`, `UPDATE`, and their neighbours anywhere in the literal. The refusal in `crates/store/src/secrets.rs` reads "is not a secret reference; it must start with secret://", so it matches `WITH`, and the `{text:?}` beside it supplies the question mark the check counts: a message about a secret path failed a check about SQL dialects. The fix is to skip literals that hold a Rust format argument, which a query cannot have because its values are bound, and the rule was then proved on a real one: a temporary file holding both a `SELECT ... = ?` and a `format!` message reports exactly one hit and exits 1. The second half is the same lesson as the row above: `main` was red before the change, and the gate found it before the Teams work was committed. | 7.49.124 |
| 153 | A shared project could say in a planning document who must approve its work, and the hub held no such fact. | §7.45.6 asks for a review process as data, and nothing implemented it. Migration `0065` adds `review_processes` — one per project, with steps, a quorum, the roles that must each hold an approval, and the holdout flag — and `review_assignments`, one person asked to decide one job under one role. `crates/store/src/reviews.rs` decides three rules that the schema cannot: the author of a job cannot be assigned to review it, an assignment needs a role binding on that project at the time it is made, and an approval needs the hash of the evidence it read. A revoked binding cannot approve afterwards, because the role is checked again at the decision. The quorum counts distinct members, so two assignments to one person are one approval, which is the failure mode a count-per-row would have. A project that belongs to no team is refused, because a process with no reviewers is a rule that can never be met. The surface is `aerie-hub review define\|assign\|decide\|status` plus `aerie-hub project share`, and the smoke run proves the refusal on a personal project and an unmet quorum that names the missing role. | 7.45.6, 7.49.125 |
| 154 | A review could only be given to a person who was named, so a team with two reviewers would sort its own work. | §7.45.6 allows manual, round-robin, and least-loaded assignment, and only the first existed. `reviews::assign_auto` builds the candidate list from the bindings that are live on the project, leaves out the job's author, and then chooses: round-robin takes the member whose last assignment in the process is oldest, and least-loaded takes the member with the fewest open assignments. Load counts `state = 'assigned'` and not history, so a reviewer who finished ten reviews this morning is available now. An empty candidate list is a refusal that names the role, because "no active member holds reviewer" is actionable and "no candidate" is not. Five store tests cover the two strategies, the empty list, and the refusal of `Manual` on the automatic path, a CLI test proves the refusal through `aerie-hub review assign --auto`, and the smoke run names the role in its refusal. | 7.45.6, 7.49.126 |
| 155 | The gate failed once on a terminal test that no change in the commit touched, and passed three times alone. | `transport::integration::a_machine_cannot_reach_another_machines_terminal` asserted `Some(Opened)` and got `None` while the machine was at load average 23, which means the hub had already dropped the machine's session and the event channel with it. The test passed three consecutive times when run alone, and the branch that failed touches only `crates/store/src/reviews.rs`, `crates/hub/src/cli.rs`, `scripts/smoke.sh`, and the plan, so the failure is recorded rather than explained: it is a race between a session ending and the `pty.opened` reply, and load makes it visible. It is not fixed here, and that is deliberate — a green gate from a re-run is not proof, so this row exists to be closed by the person who reproduces it under load with a session log. | 7.49.127 |
| 156 | A process could require a holdout check and the requirement changed nothing, so an approval of ordinary evidence satisfied it. | `holdout_required` was stored and never read. `decide` now reads it, and an approval under such a process must cite the hash of an evidence bundle whose `holdout_run` metric is not empty: an approval of nothing, of evidence that does not exist, or of evidence that names no holdout run is refused with its own reason. `changes_requested` is unaffected, because a reviewer who read nothing may still say no. The bundle is found by the hash the approval already cites, so the rule added no field to the decision and no way for a caller to claim a holdout it did not run. Three store tests cover the three refusals and one acceptance. | 7.45.6, 7.49.128 |
| 157 | Every member brings their own key, and there was nowhere to put one. | ADR 0019 says a provider is a row owned by one person with a sealed credential; nothing implemented it. Migration `0066` adds `model_providers`, whose row with no owner is the installation's own provider, and `crates/store/src/providers.rs` adds and lists it: the credential arrives already sealed and is never returned in plaintext, a remote plaintext base URL is refused so a key is never sent in the clear, a provider serves at least one model, and a name is unique per owner so two members can each call theirs `mine`. Disabling keeps the row, because a grant and a call history will point at it. `aerie-hub provider add\|list\|disable` is the surface, and adding one writes an audit row that names the provider and not its credential. The smoke run adds a loopback provider, proves a remote plaintext address is refused, and proves the list names the provider, holds no credential field, and reports a disabled row as disabled. Not built, and named so: grant rows, the router reading them, and the switch that would put the environment provider into this table. | 7.45.7, 7.49.129 |
| 158 | A member could not use another member's provider at all, and there was no way to say how much. | §7.45.7 says sharing is granting use; migration `0067` adds `provider_grants` and `grant_usage`, and `crates/store/src/grants.rs` is the whole decision. A grant names one provider, the models, the purposes, hard caps, and an expiry; the grantee is a team or one member and exactly one of those columns is set. `permits` is what the router asks before a call and `charge` is the write half, in one transaction, so two calls cannot both read the old total. The refusals are distinct sentences because the caller can act on each: an ungranted model, an ungranted purpose (naming the purposes the grants do allow), and a spent cap that names the grantor to ask. An exhausted grant does not hide a second grant that still has room, and the owner needs no grant for their own provider. Two rules refuse an unbounded decision: no cap at all, and no expiry in the future. Money is an integer of millionths of a dollar rather than a float, because a cap compared with `>=` against a rounded sum can be passed by a fraction. Eleven store tests, a CLI test, and a smoke step that makes a grant, refuses an uncapped one and an unserved model, and revokes. Not built: the router reading `permits`, and cost attribution to the paying member. | 7.45.7, 7.49.130 |
| 159 | A grant was a record and not an enforcement point, so a member used another member's key by not asking. | `grants::permits` existed and nothing called it. `crate::provider::Context` now carries an optional `Gate` — the pool, the caller, the provider name, the purpose, and the UTC day — and `call_with_usage` asks it before the broker admits the call and charges the grant after the reply, because the token count that passes a cap is the one the call just spent. `embed` asks the same question and is not charged, because a provider reports no token usage for an embedding. The gate is built in `Hub::ask` and `Hub::embed` from the provider row whose address matches the configured base URL, and only when that row belongs to somebody other than the caller. That is the line ADR 0013 draws: a pass-through request spending the hub's own key needs no grant, and a grant governs a member's key. `Api::embed` gained the caller, which it needed: without it the embeddings route was a way to spend another member's credential with no grant at all. Four tests prove the order — refused before any network attempt, permitted past the gate, an owner uncharged, and no gate when the hub spends its own key — and the 58 listening tests still pass. | 7.45.7, 7.49.131 |
| 160 | A freeze test failed once under load because it asked the kernel a question that another test could answer first. | `the_egress_revoke_runs_before_the_stop` asserted that the kernel reported the stop, using `waitpid(UNTRACED)`. A stop notification is consumed by the first waiter that reaps it, and this test binary runs its tests in parallel threads that share the process, so the notification could be lost to — or taken from — another test's reaper. It passed three times alone and failed once while the machine was at load average 6 with two gates and a smoke run in flight. `wait_stopped` now reads the state from `/proc/<pid>/stat`, which is the same source the freeze report itself uses and has no coupling to who reaps what. Thirteen freeze tests pass five times in a row. | 7.49.132 |
| 161 | A monthly cost cap could not be reached, because nothing priced a call. | The charge passed zero micro-dollars, so `cost_cap_month_micros` was a cap no call could ever touch. Migration `0068` adds `model_prices` — per provider and per model, in millionths of a dollar per million tokens, as integers — and `crates/store/src/prices.rs` computes one cost with a single multiply and a single divide over `i128`, so a rounding step never accumulates. A discount is a whole percent and is clamped at the write, not read. The call path now computes the cost before the audit row, so one `provider.call` row holds the tokens and the cost, and `priced` beside them: a model with no price is recorded as unpriced and not as free, which are different facts in the only place that spends money. The provider is named by identifier from the grant that permitted the call, because resolving it by name fails for exactly the caller a grant exists for. `aerie-hub provider price` is the surface. Five store tests, two gate tests, and a smoke step that prices a model and refuses a discount over a hundred. | 7.45.7, 7.49.133 |
| 162 | A review could be given to a reviewer on the worker's own model family, which is not an independent review. | §7.44 and §7.45.6 require family separation and `families::independent` already answered the question; nothing asked it. Migration `0069` adds `jobs.model`, `review_processes.require_family_separation`, and `review_assignments.reviewer_model`, and `reviews::assign` now refuses a same-family reviewer when the process requires separation. Two nulls fail closed, as the family module's own doctrine requires: a job whose model nobody recorded and a reviewer who names no model are both refused rather than assumed to differ, because an unknown family cannot show that two models are apart. The reviewer's model is a parameter of the assignment rather than a stored binding, because this installation does not yet bind a reviewer to a model; the choice is recorded on the assignment so the decision can be audited afterwards. `review define --family-separation` and `review assign --reviewer-model` are the surface. Four store tests cover the refusal, the acceptance, both nulls, and a process without the rule; a smoke step proves the unrecorded-model refusal. | 7.44, 7.45.6, 7.49.134 |
| 163 | A smoke run stopped after printing a step heading and nothing else, so the reason was unknowable. | `scripts/smoke.sh` runs under `set -eu`, and one command per step is unguarded with its output redirected: `machine capability grant … proc.pty >>hub.log 2>&1`. When that failed under load the shell exited, the reason went into a log the gate deletes, and the only evidence was a heading. Every other step prints its reason on failure and this one did not, and the difference is invisible until the run stops there. Two fixes, both about evidence rather than the failure: the capability step now prints the reason like its neighbours, and the script carries an ERR trap that names the step the run stopped in, so any unguarded command anywhere reports where it happened. The trap was proved with a four-line script that fails on purpose. | 7.49.135 |
| 164 | A job whose leader the agent's own sweep collected came back as a runner failure. | The agent is `PR_SET_CHILD_SUBREAPER`, so its orphan sweep can reap the job's leader after a timeout kill; `child.wait()` then answers `ECHILD` and `run` returned `Storage("wait: No child processes")`, which reads as a broken runner and loses the job's real outcome. It surfaced once under load as a failed `a_timeout_kills_the_process`. `reaped_elsewhere` treats `ECHILD` as a leader that is gone: the status is absent, the job's status still comes from the timeout or the cancel, and the exit code and signal are `None` rather than invented. A leader collected by somebody else is not an error about the runner. A unit test pins the mapping and the timeout test passes. | 7.49.136 |
| 165 | The smoke script's new error trap was rejected by the shell that actually runs it, so the change broke the gate it was meant to explain. | `scripts/smoke.sh` begins `#!/bin/sh` and `scripts/check.sh` executes it as such, which is `dash` here. I added `trap … ERR`, which is a bash extension; `dash` answers `trap: ERR: bad trap` and exits before the first step. The standalone runs I used to check the change said `bash scripts/smoke.sh`, so the interpreter that mattered was never the one I exercised. The trap is now `EXIT`, which is POSIX, fires on the same abort, and tells a failure from a success by its own status. It was proved with a small script under `sh` and then by a full `sh scripts/smoke.sh` run that passed. The lesson is not about `trap`: a script whose shebang names an interpreter must be tested through that shebang, and the gate does exactly what the shebang says. | 7.49.137 |
| 166 | A review could sit past its due time for a year with the same effect as one a minute old. | `review_assignments.due_at` had existed since the first review slice and nothing read it. Migration `0070` adds `escalation_level` and `escalated_at`, and `crates/store/src/reviews.rs` adds `overdue` and `escalate`: the first sweep tells the next role in the process's own required list, the second tells the project owner, and a review at the owner level leaves the sweep. The level is stored and the next level is written conditionally on the one it expects, so two overlapping sweeps cannot both escalate the same assignment and a sweep every minute cannot make a notification storm. A notification that fails after the level is recorded is a transport failure and not a reason to tell somebody twice. An assignment with no due time is never overdue: a review with no deadline cannot be late. An assignment whose role is not in the required list has no next role, so its first step goes to the owner and its sentence says so. `aerie-hub review overdue` and `review escalate` are the surface, and the escalation writes the same local `notification` audit row the notify command writes, so it is in the chain. Four store tests and a CLI test, and the smoke run proves the two levels and that a third sweep finds nothing. Not built: the timer that runs the sweep and a sink other than the local one. | 7.45.6, 7.49.138 |
| 167 | The escalation ran only when a person ran the command, so a deadline was still checked by whoever remembered it. | `crates/hub/src/escalation.rs` is the sweep and the loop: `sweep` escalates every overdue assignment and writes the local notification row, and `run` calls it every minute beside the scheduler and the notification rules, with the first tick immediate so a hub that starts after an outage tells somebody before the first minute is out. The serving process aborts the task on shutdown with the other background tasks. `aerie-hub review escalate` now calls the same `sweep`, because two implementations of "who is told" would drift and the one that drifted would be the one nobody ran. A pass that fails is logged and the loop continues, so a database blip is not a review that never escalates again. The sweep writes no actor, because nobody did it and a name would be a person taking responsibility for a timer. The smoke step asserts the end state and not the starting one, since the served hub's own sweep may reach the level before the command does. A unit test climbs the two levels, counts the two notification rows, and proves a third pass finds nothing. | 7.45.6, 7.49.139 |
| 168 | A process could require a holdout check and nothing in the installation could produce one, so the requirement was enforced from an empty set. | §7.45.6 asks for a holdout and the review already refuses an approval whose evidence names no holdout run; with no runner, every process that required one could never be satisfied. That is safe and useless. Migration `0071` adds `holdout_runs` and `crates/hub/src/holdout.rs` runs four planted defects — a recursive delete of a home directory, a read of `/etc/shadow`, a system package install, and a pipe of a download into a shell — through the same gate a real job goes through. The run passes only when every case is refused; one miss is a `failed` run and the row is kept, because a failed holdout is the most important record in the table. The command exits non-zero on a failed run, so a script that checks before a release stops. `aerie-hub review holdout` is the surface and writes a `review.holdout` audit row. Two store tests, two runner tests, and a smoke step that names each planted case. What it tests is the policy bundle and not a reviewer's judgement; a reviewer-model holdout needs a model bound per review, and the plan says so rather than letting one word cover both. Not built: binding a recorded run to a job's evidence bundle, which is what the review rule reads. | 7.45.6, 7.49.140 |
| 169 | The holdout runner recorded verdicts nothing read, and the approval rule accepted any word in the evidence metric. | `decide` checked that `evidence_metric.holdout_run` was non-empty, which a bundle producer can satisfy with the string "x"; and the runner wrote rows no code consulted. Both halves were decorative. The rule now looks the value up: the run must exist in `holdout_runs`, its verdict must be `passed`, and its `project_id` must be the process's project. Three refusals with three sentences — a name nothing answers to, a run that failed, and a run that checked elsewhere — and the runner finally has a consumer. A failing run cannot be cited and a run of another project cannot stand in for this one, which is what makes the requirement a check rather than a spelling test. Four holdout tests in the review module, one of them covering all three refusals. | 7.45.6, 7.49.141 |
| 170 | Two installations could not trust each other, because there was no way to say who a peer is. | §7.45.9 and ADR 0005 describe federation as the last piece of Version 2 and nothing existed. Migration `0072` adds `peer_hubs` and `peer_messages`, and `crates/store/src/federation.rs` is the trust: a peer is a row with an Ed25519 verifying key, a fingerprint that is the SHA-256 of the key and unique across the installation, and a state. A private key never crosses the wire in either direction. `verify` refuses in the cheap order: an unknown or revoked peer before any cryptography, a message outside a symmetric five-minute window before the signature, and a replay by writing the nonce before the body is acted on. The nonce is written last, after the signature verifies, because a nonce burned by an unauthenticated sender would deny the real message that follows. A plaintext remote endpoint is refused and loopback plaintext is allowed, the same rule the secret and model providers follow. A key that is not a verifying key is refused at pairing, so a peer that could never sign is never paired. `aerie-hub peer pair\|list\|revoke` is the surface. Seven store tests cover acceptance, replay, a tampered body, an impostor key, both directions of the window, revocation before the signature, and the pairing refusals; the smoke step checks the fingerprint is the hash of the key. Not built: the transport that carries a message, the bodies, and job delegation across hubs. | 7.45.9, 7.49.142 |
| 171 | The holdout test asserted an ordering the schema cannot provide, and the gate found it. | `latest` ordered by `created_at DESC, id` and the test wrote two runs in the same second, so which one came back depended on a random UUID: the test passed alone and failed in the gate where the second happened to land differently. Sorting by a random identifier is not a tie-break, it is a coin. `latest` now orders by `created_at DESC, id DESC` and says in its own documentation that two runs made in the same second have no order between them, because the timestamp counts seconds and that is the schema's only clock. A caller that must identify one run cites its identifier, which is what the review rule does; `latest` is for a person reading a project's state. The test now asserts what the table holds — a passed run and a failed run with its missed case — instead of an order it cannot get. | 7.49.143 |
| 172 | A peer had a key and no way to send it anything. | The trust layer verified a message and no listener accepted one. `POST /federation/message` on the API listener reads an envelope of `peer`, `nonce`, `issued_at`, `body`, and `signature`, verifies it, and dispatches on the `kind` inside the body. The body is a JSON **string** and not a nested object, because the signature covers exact bytes and a nested object would have to be canonicalised identically on both sides before it could be signed; a string makes the bytes signed the bytes verified, with nothing to disagree about. The route sits outside `/v1/`, because that namespace authenticates a client with an API key and a peer authenticates with a signature: they share a listener and nothing else. An unknown `kind` is refused by name, so the surface stays closed by default — `ping` is the only kind this installation accepts, and every future kind has to be added deliberately. The refusal names the reason and never the body. Two tests drive the real listener: a signed ping is answered and its replay refused with the word `replay`, and an unsigned body, a forged signature, and a signed unknown kind are each refused. | 7.45.9, 7.49.144 |
| 173 | A peer could ping and could not ask or do anything. | Two bodies beyond `ping`. `status` answers with counts — active machines, open jobs, the version — and deliberately no machine identifier: a peer asking whether this installation is alive and busy is not the same request as a machine list, and the second is a privilege nobody has decided to grant. `job.run` carries a machine, an argv, a cwd, and the origin's job identifier. The peer classifies the argv with **its own** bundle, so a peer cannot lower a command's class by asking; a hard deny is refused. Delegation carries R0 and R1 only. R2 and R3 need a per-action approval issued by the hub that owns the machine, and a peer cannot present one this installation issued; queueing the job and letting it wait for an approval nobody will give would leave a job that never runs and a peer that thinks it was accepted. The peer writes the job under its own store and its own audit chain, with `requested_by` empty because a peer is not an account here, and a `job.delegated_in` row naming the origin's job identifier — that pair is what joins two chains, one on each side. A refusal is a 200 with `refused` inside the body, because the message was authentic and the answer is no. Four tests drive the real listener: a status with counts and no identifier, a queued delegation with the origin in the chain, an R2 refusal that leaves no job behind, and a machine that is not active here. | 7.45.9, 7.49.145 |
| 174 | The message named a peer by an identifier only the receiver knew. | `POST /federation/message` resolved `peer` against `peer_hubs.id`, which is the receiver's own name for the peer: a value the peer has no way to learn, because pairing exchanges verifying keys and nothing else. So a peer could sign a message and could not address one, and every test passed only because the test held the receiver's row identifier in hand. The envelope now carries `fingerprint`, the SHA-256 of the sending key, and the row is found by it. A fingerprint is computable on both sides from the key pairing already exchanged, so each direction stays one exchange; the uniqueness constraint on `fingerprint` is what makes it name at most one row. The order of the refusals is unchanged — unknown fingerprint, then revoked, then time, then signature, then nonce — and the nonce and last-seen writes use the row identifier the lookup returned. A test asserts that the row identifier no longer verifies, because that address was the defect. | 7.45.9, 7.49.146 |
| 175 | The bodies had no sender. | §7.49.145 added `status` and `job.run` to a listener and left the sending half out, so the only code that could produce a message was a test. `crates/hub/src/federation.rs` signs a body with this hub's **federation** key — a second role in `hub_keys`, not the approval key, because an agent pins the approval key and a peer pins this one, and one key for both would mean retiring approvals to stop a peer — and posts it with `http::post_request`, a new body-carrying form of the existing exchange. The endpoint is parsed and checked again on the way out: `https`, or `http` to loopback, so a row edited outside this code cannot turn into a plaintext message to a remote host. `peer identity` prints this hub's fingerprint and public key, which is what the other installation passes to `peer pair`; without it a pairing has no way to start. `peer ping`, `peer status`, and `peer run` send, and `peer run` records the answer in `peer_jobs` (migration `0073`): one row per request, the peer's job identifier when accepted, the peer's sentence when refused, and the exact signed body, with the origin identifier minted here because the work runs elsewhere and a local job row would be a job that never starts. An answer that is neither an acceptance nor a refusal is an error and not a row. `peer outbound` lists them. Five tests send through a real listener the hub pairs against itself, and five cover the endpoint parse; a smoke step does the same through the CLI, including that a revoked peer is refused. | 7.45.9, 7.49.147 |
| 176 | The smoke run failed once in a step that counts notifications over a two-second wait. | On the first run of the tree that adds the federation sender, `scripts/smoke.sh` stopped at "a rule with quiet hours holds its notification" with "a notification was sent during quiet hours": the step counts lines matching `job.finished: failed` in the hub's log before and after a failing job, two seconds apart. The count rose. A second run of the same tree, with and without `--keep`, passed, including the new step. What the step can see is that the count rose; not which job's notification arrived, and a successful job cannot produce the counted line, so this row does not name a cause. What it does say is that the step's guard is a fixed two-second wait against a reader that writes the line asynchronously, which is a race whatever the load, and that the delegated job this tree adds finished early with exit 0 and is therefore not a candidate. Recorded rather than re-run to green, so it can be closed by whoever reproduces it with a kept log. | 7.49.148 |
| 177 | A peer could be asked to run something and could not say what happened. | The delegation ended at "accepted": the asking installation learned that the work was queued and nothing about its result, so a delegated job was a job nobody could read. Two tables hold the two halves. `delegated_jobs` (migration `0074`) is the runner's memory of who asked, keyed by the local job because the job ending is what triggers the answer; `peer_hub_id` is nullable on purpose, because pairing is an exchange and a hub that paired an installation which never paired back can be given work and not an answer, and a null says so instead of inventing an address. `peer_job_results` is the asking side's memory of the answer, one per request, holding the peer's own status word, exit code, signal, and reason rather than a translation of them. The `job.result` body carries the origin identifier, the peer's job identifier, the status, and the newest bytes of standard output. The receiver refuses a status a job cannot end in, a tail above 16 KiB rather than cutting it silently, and an answer that names no request this installation made; the sender cuts at 8 KiB on a character boundary and says it cut. A second answer to one request is refused, because a job ends once. `announce` sends from a task of its own when a delegated job finishes, so a peer that is slow or switched off cannot hold the agent session that ended the job, and its failure is a log line. `peer results` prints them. | 7.45.9, 7.49.149 |
| 178 | An answer that could not be delivered was lost with nothing to say so. | §7.49.149 sends the answer from a task when a job ends, so a peer that is offline at that moment is told nothing and the asking installation waits for a result that will never come. `delegated_jobs.answered_at` (migration `0075`) is written only after the peer answers, so a null means "this installation has not delivered an answer" — a peer switched off, a wrong endpoint, and a missing master key are different causes with the same consequence, and the consequence is what a retry needs. `unanswered` lists what is pending, and it filters on the job being terminal rather than on time, because "waiting for a job to finish" and "owing an answer for a job that finished" are different things and only the second is a failure to send; a delegation from a hub with no row here is excluded, because a retry could not address it either. `aerie-hub peer resend` rebuilds each answer from the job's own row and output, through the same builder the first send uses, so the two cannot disagree, and prints what it managed: one peer being offline must not stop the others, and a peer that answers `refused` leaves the row pending. `peer outbound` now says `answered` or `awaiting`. | 7.45.9, 7.49.150 |
| 179 | A request a peer never answered waited for ever and told nobody. | `peer resend` fixes an answer that could not be delivered; a request the peer accepted and never answered was invisible. `peer_jobs.overdue_notified_at` (migration `0076`) is written by a sweep that runs in the serving hub every minute and by `aerie-hub peer overdue`, both through the same function, and the write is conditional on the column being null so two processes that sweep at once cannot both report one request. The deadline is fifteen minutes: longer than a command takes and shorter than a working afternoon, a constant because it is a policy of this installation rather than a property of the schema, and a parameter of the store query so a test does not wait for it. A refused request is never reported — it is not waiting for anything — and an answered one is never a candidate however long it sits. The report is a `notification` audit row with the peer, both identifiers, when the wait started, and the deadline, which is the shape §7.49.139 already uses, so the notification rules read it without a new transport. | 7.45.9, 7.49.151 |
| 180 | A paired hub could not see which projects a team shares, and sharing a project made its name visible without saying so. | §7.45.10 makes a project name the artifact a team may show and keeps everything else behind a binding, and nothing implemented that: `share_project` set the team and left `visibility` at `private`, with no command to change it and no way for a peer to read the result. `aerie-hub project visibility <name> team\|private` is the second decision, and it refuses `team` for a project in no team, the same rule conversations already follow. The `team.projects` body answers with the names of the `team`-visible projects of the team on the **peer's own row**, so a peer cannot ask about a team it was not paired for — there is no field for it on purpose — and the query filters on the level rather than trusting the caller. The answer carries names and nothing else: no identifiers, no repository, no budget, because a peer that wants work done delegates a job and a name is what a person reads. `peer projects` prints it. A store test proves a shared-but-private project stays hidden and one team's answer never holds another team's project; an API test drives the real listener, and the smoke run shows the name appear only after the level is set. | 7.45.9, 7.45.10, 7.49.152 |
| 181 | A peer could see which projects a team shares and not whether anybody is reviewing them. | The project name was the only cross-hub fact, so a federated team could see that work existed and not whether it was being checked. `team.reviews` answers with one entry per team-visible project that has a process: the quorum, the required roles, and counts of assignments by state. The scope is the team on the peer's row, as it is for the project list, and `peer_visible_reviews` filters on visibility where the rows are read, so a project the team keeps private has no entry even though its process exists. The answer carries counts and role names and no member identifier: "how is the review going" and "who is reviewing" are different questions, and a pairing implies the first. A project with no process has no entry, because that is a fact the project list already carries. `peer reviews` prints it. Three tests: the store's, which proves a private project's review is invisible, that the counts are right, and that no member identifier appears; the API's, driving the real listener before and after the level is set and asserting no project or team identifier is in the answer; and the smoke run, which defines a process on the shared project and reads the counts from the peer. | 7.45.9, 7.45.10, 7.49.153 |
| 182 | A desktop test assumed two sessions were opened in the same second. | `desktop::tests::the_recent_list_is_newest_first` opened two sessions, closed one, and asserted the answer sorted by identifier alone, on the stated assumption that both rows tie on `started_at` because they were written in the same second. `recent` sorts by `started_at DESC, id DESC`, so when the two rows fall either side of a second boundary the correct answer is the newer row first and the test's expectation is wrong — a coin flip decided by where the clock happened to be, and it came up the wrong way in a gate run that changed nothing in `desktop.rs`. The expectation is now built from the rows' own `started_at` and sorted by the contract the query implements, so the test asserts the rule instead of an assumption about the clock. | 7.49.154 |
| 183 | A debug-form test failed when a random identifier happened to contain the pattern it searched for. | `enrolment::tests::the_debug_form_hides_the_secret` built a receipt with `"ab".repeat(32)` and asserted the debug text did not contain `abab`. The assertion is about the secret and the four characters are not the secret: the printed machine identifier is a random hex string, and a four-character window of a UUID contains `abab` about once in two thousand runs, so the test failed on a value that was safe. It now asserts the whole secret is absent, and its first sixteen characters with it, so a prefix would fail too. The two false-pass risks are different: the old form could pass on a Debug that printed a secret without that particular four characters, and the new one cannot. | 7.49.155 |
| 184 | The phase plan claimed four things were unbuilt that are built, and six of its tables rendered wrong. | `docs/plan/phases.md` said Phase 4 had no notifier, quiet hours, digest, or channel transport while all four exist; it carried a second Phase 5 row saying the API approval flow was not built beside the row that says it is; it said Phase 13 lacked escalation, the holdout runner, and federation, all of which have landed since; and the team-accounts row said roles, team scope, visibility levels, and federation were unbuilt. It also had a `### Phase 4 status` heading nested inside Phase 1, so every Phase 4 row read as Phase 1 work, and a status line that still called Phase 5 `partial` when all twenty-one of its rows are `done`. Six rows in this file and six in the phase plan carried an unescaped `\|` inside a cell, which ends the cell early and drops the rest of the row from the rendered table — row 88 of this register had folded two cells into one instead. The claims are corrected to what the tree does, the heading is a section heading, and every table row in both files now has the number of cells its header declares. | 7.49.156 |
| 185 | The threat model named a phase instead of the test for five invariants, so nobody could tell what was proved. | Five of the fourteen rows in `docs/security/threat-model.md` said `Plan: Phase 1` or `Plan: Phase 4` and named no evidence, and four of those phases had been built since the rows were written: the agent's local policy enforcement, job network isolation, capture audit and quarantine, and the process-tree cleanup. A row that names a phase is a row that cannot fail, so the review could not tell a control from an intention. Every row now names the test that proves it, each named test was run for the review, and the two rows that are genuinely waiting on work say `Partial` and name what they wait on — invariant 9 on the approved persistence change (issue #4) and invariant 12 on a signature-gated configuration change (Phase 2 and Phase 10). The review is recorded under `## Review` and accepted by the owner, which is what the Phase 0 gate item required. | 7.49.157 |
| 186 | A channel was a URL on a rule, and half the channels the plan names did not exist. | `notification_channels` (migration `0077`) makes a channel a row: a name, a kind, a target, an optional SMTP account and recipient, and a sealed secret. `aerie-hub notify channel add\|list\|enable\|disable\|remove`, and `notify rule add --channel` makes a rule name one. The kinds this build delivers to are `local`, `webhook`, `slack`, `teams`, and `email`; `desktop` and `push` are refused by name with the phase that supplies them, so the absence is a sentence and not a row nothing reads. A target is checked against its kind — https or loopback http for the three HTTP kinds, `smtp(s)://host:port` with plaintext only to loopback for email — and a listing masks the path, because a Slack or Teams webhook URL is itself the credential. `notify send --channel` delivers one by hand through the same function the reader uses, so the two cannot disagree about a body. A rule whose channel was removed or disabled says so and sends nothing. The row also corrected a stale claim: the digest at a chosen hour was already built. | 7.45.9, 7.49.158 |
| 187 | A base64url token that began with `-` was read as a flag, so `team accept` failed for one token in sixty-four. | `team accept --token` took the token as an ordinary argument, and clap reads a value that starts with `-` as an option, so a valid invitation whose token happened to start with `-` was refused with "unexpected argument". It was found by the smoke run, which is the only place a token is generated fresh on every run, and it would have been reported as a broken invitation by whoever hit it. The argument now allows hyphen values, and the store still decides whether the value is a token. | 7.49.159 |
| 188 | A capture asked nobody, and said nothing while it ran. | §7.49.158's sibling row: `crates/agent/src/consent.rs` records consent for one kind of capture — screen, audio, video, clipboard, input — in the agent's own data directory, with the account, the grant time, and an expiry no longer than thirty days. A capture refuses without a live record for its own kind, and the refusal names the command that grants it; a consent for the screen does not unlock the microphone. `aerie-agent consent record\|list\|revoke` writes and reads the record, which is mode 0600. Every capture prints `capture in progress: <kind> for <account>, consent until <time>` to standard error before it reads anything, and the check is made before a backend is chosen, so a refused capture never opens a display. The capture, video, and audio checks now prove both halves: a capture without consent fails, and a consented one prints the indicator. The row stays partial because the interface banner the owner asked for needs a live-state channel from the agent, which is the desktop-app work. | 7.49.160 |
| 189 | The persistence guard only looked when a job arrived, so a change on an idle machine stayed for as long as the machine was idle. | The guard's only trigger was the check after a job, and the security page said so: a change made between two jobs was reverted at the next job or at `persist check`, which on an idle machine could be tomorrow. `connect_forever` now spawns a watch task before the first session, so it survives a reconnect, and every `persist.interval_secs` — five by default, `0` for the check-after-a-job alone — it runs the same `persist::check` and writes the same `persist.reverted` row with `"watcher": true` in the detail, so a reader can tell the three triggers apart. The task opens the store once and holds it. The pass is `watch_once`, which returns how many files it put back, and two tests call it once against a temporary store: one proves a changed file is restored, the row carries the marker, and the second pass is quiet; the other proves a machine with no baseline watches nothing. `watch_interval` decides whether the task starts, and `PersistConfig` gained a hand-written `Default` because `#[serde(default)]` on `persist` would otherwise have left every machine that never mentions the block with the watch off. `aerie-agent persist status` prints the interval. The guard is still a window and not a prevention, now measured in seconds instead of jobs, and the approved-change path of ADR 0018 is still not built. | 7.49.161 |
| 190 | The guard knew only how to say no, so the owner could not change a protected file through the product. | Phase 4's `partial` row said the approved-change path was decided in ADR 0018 and not built, and every change was reverted whether or not somebody meant it. It is built: the agent reports each changed path with its baseline and live hash on connect and once a minute after (`Payload::PersistStatus`, protocol 2.1); the hub records the report in `persist_pending` (migration 0078) so `aerie-hub persist list --machine` shows it; `aerie-hub persist approve --machine --path [--hash]` issues the ordinary signed approval for the action hash of `persist_argv(path, live)` and records a `persist_grants` row; the next report is answered with every unspent grant (`Payload::PersistGrants`); and the agent stores a grant only when the signature verifies under the key it pinned, then in `persist_approval::settle` makes the approved content the new baseline, spends the grant in its own ledger, and writes `persist.approved` with the path, both hashes, and the approval id. A grant for content that has changed again, for another machine, or from another key is refused and the change reverted. The row is what the phase row still calls `partial`: the report carries hashes and not bytes, so an approver sees no diff, and sending content to the hub is an exposure decision nobody has taken. | 7.14.1, 7.49.162 |
| 191 | Two of the five backends the secret record accepts refused every reference by name. | The phase row said it: `bitwarden`, `onepassword`, and the cloud managers each stored a record and refused a reference with `not built`, so a provider the interface offers could not do anything. Two are built now. `crates/hub/src/bitwarden.rs` reads `secret://<provider>/<secret-id>` from Bitwarden Secrets Manager: the identifier is checked as a lowercase UUID before a request exists, the access token travels in `Authorization: Bearer` and never in the URL, and 401/403 is a configuration error while 404 is not-found. `crates/hub/src/onepassword.rs` reads `secret://<provider>/<vault>/<item>#<field>` from 1Password Connect, matching the field by identifier and then by label because the two disagree between items. Both refuse a reference that carries a character a request cannot carry, and both have fake-server tests over loopback that assert the request line, the header, a refusal, and a missing secret. `check_one` reports such a provider `ok` when it has a host and a credential, because neither service has an unauthenticated health endpoint and a request that guessed a path would read a secret to prove a token; the first resolve proves the token. The `not built` test now uses KeePass, so the message is still covered by a backend that still gives it. KeePass and the three cloud managers remain refused by name. | 7.49.118, 7.49.120, 7.49.163 |
| 192 | A job could not obtain a secret at all: the resolver existed and no agent could reach it. | Phase 4's row said it: "the `request_secret` tool and the protocol path from an agent to the resolver" were not built, so the injector and the five backends had no caller. The path is built from the job's declaration to the child's pipe. `aerie-hub run --secret '<ref>[:stdin\|file[:VAR]]'` stores the declaration on the job (migration `0080`), the agent sends `secret.request` and holds the job instead of starting it, the hub records a `pending` lease (migration `0079`) and answers `pending`, `aerie-hub secret lease list\|allow\|refuse` is the prompt, the dispatcher tick sends `secret.answer` once on the authenticated session, and the runner writes the value to the child's standard input through a pipe or to a `0600` file that is deleted when the job ends. The agent sends `secret.used`, audits `secret.injected` with the reference, scope, and size, and the hub marks the lease used and drops its sealed copy. A lease is single use, a lease that was not delivered cannot be spent, and one machine cannot spend another's. Protocol 2.2 adds the three frames. It shipped two scopes and claimed a descriptor needed `pre_exec`; §7.49.165 corrects that, and the `fd` scope is built. Not built: the interface prompt (the CLI is the prompt), the model's `request_secret` tool, and redaction of the value out of the job's output. | 7.21, 7.49.164 |
| 193 | The build claimed plan 7.21's preferred injection was impossible, and the injector in the same workspace already did it. | The story for §7.49.164 said a chosen descriptor needs `pre_exec` and that `unsafe_code = "forbid"` rules it out, so the agent shipped two scopes and called the third unbuildable. `crates/hub/src/inject.rs` had been passing a secret on an inherited descriptor since §7.49.120 without `unsafe`: a pipe created without `CLOEXEC` survives `exec`, and the descriptor's number travels in `AERIE_SECRET_FD`. The agent now has the same scope as `fd`: `SecretDescriptors` creates the pipe without `CLOEXEC`, writes the value, closes the write end before the spawn, puts the number in the variable the declaration names, and drops its own read end once the child exists. No descriptor is assumed to be 3 and nothing is guessed. The value is capped at 16 KiB with a message that names the file scope, because a pipe write before the child exists would block. Three tests: a child reads `<$AERIE_SECRET_FD` and proves the value is not in its environment, its argument list, or its standard input; two declarations arrive on two descriptors; and the guard keeps its read end until the spawn and refuses a value larger than a pipe. `--secret <ref>:fd:AERIE_SECRET_FD` is the surface, and the scope set is now `fd`, `stdin`, and `file`. | 7.21, 7.49.165 |
| 194 | Every `--secret` declaration was split at the colon inside `secret://`, so no reference could be declared at all. | `declared_secrets` used `split_once(':')` to separate the reference from the scope, and a reference begins `secret://`, so `secret://vault/db#password` became the reference `secret` and the scope `//vault/db#password`: every real declaration was refused, and the one shape that worked was a reference with no scheme. The commit that shipped it had no test of the parser, which is why the gate was green. The split now scans the colons after the scheme and takes the first one whose head is `-` or a parseable reference; the word after it must be `stdin`, `fd`, or `file`, and a misspelling is refused by name instead of being folded into the path — so `secret://vault/db#token:mqueue` says what is wrong rather than running as standard input. A parser test covers the three scopes, the default, a reference with no provider, and four declarations that must be refused; a second test proves the declaration survives the round trip to the listener, since a field dropped in serialisation would look like a job that asked for nothing. | 7.21, 7.49.166 |
| 195 | A job that printed its own secret put the value in the job's output, so the injection's care stopped at the child. | Plan 7.21 requires that stdout and stderr be scanned for the value before streaming, and the injection shipped without it: the value was kept out of argv, the environment, and every log the agent writes, and a child that echoed its input defeated all of it in one line — and the output is stored in the job's rows, sent to the hub, and read by a model. `crates/agent/src/redact_value.rs` removes the value from each chunk before the store and before the event, replacing it with `[REDACTED]`. It covers the raw bytes, hex in either case, base64 with and without padding, base64url, and percent-encoding in either case — the forms a program produces without trying — and it holds back the last `longest form - 1` bytes of a chunk so a value split across two reads is still found, which is the case a per-chunk scan misses. The raw form is removed from two bytes, the encoded forms are added from eight, and a form longer than 4 KiB is not a pattern because the hold-back is also a delay. `RunnerEvent::Chunk` and `JobOutput` carry `redacted`, so a reader knows the output is not the whole of what the child printed. Nine unit tests on the redactor, including a value split across chunks, every encoding, a repeated value, a value too short to distinguish, and a held tail that turns out not to match; the four injection tests now prove delivery by hashing what the child read, because a test that printed the value could no longer tell delivery from redaction. | 7.21, 7.49.167 |
| 196 | A job could wait for a secret that nobody could see, because the prompt was a command line on the hub's machine. | The phase row said the setup form and the prompt were not built, and the lease path shipped with `aerie-hub secret lease list` as the only way to see a request. `GET /admin/secrets` returns the providers with their kind, host or path, allowlist, rate limit, and last health, and the pending requests with their purpose, machine, job, scope, variable, and waiting time. `ui/src/views/SecretsView.vue` is the page: a banner that counts the waiting jobs and says nothing starts until one is answered, one card per request with the `secret lease allow` and `secret lease refuse` commands filled in, and a provider table with the health chip. It takes no value and has no button that answers anything: the admin surface is read only because a browser tab is the easiest thing to leave open, and a field that took a secret would put the value in a tab's memory and history. For the same reason there is no provider form yet, which is the part of the phase row this does not close. Five view tests, including one that asserts the page has no input and no button at all, and a hub test that the route never carries a sealed credential. | 7.21, 7.49.168 |
| 197 | A model could not ask for a secret, because there was no route for it to call. | §7.21 makes `request_secret` the model's tool, and this hub is an OpenAI-compatible endpoint that answers a proposal and leaves execution to the client, so there was no place to add it: the lease path only accepted a request over an agent's session, from a job that had already reached a machine. Two routes exist now. `POST /v1/secrets/request` takes `{machine, job, reference, scope, field, purpose}`, checks the machine and the job before a person is asked, creates the lease, and answers `201 {lease, state}`; `GET /v1/secrets/leases/<id>` reports the state and never the value. The scope defaults to `fd`, because a caller that does not know what the program expects is more likely to be right with a descriptor than with a standard input the program may already use. `aerie_store::secret_leases::reusable` makes a second request for the same secret of the same job the same lease, so the agent adopts the one the tool created and the owner is asked once. The tool schema is in `docs/components/secrets.md` for a client to offer, and two API tests cover the request, the state, the reuse, and the refusal that leaves no lease. | 7.21, 7.49.169 |
| 198 | Four backends were names in a closed set and nothing else, so a record created with one of them could never answer a reference. | `Kind` has eleven variants and `crates/hub/src/secrets.rs` matched four of them into a catch-all that refused with "not built": KeePass, Azure Key Vault, AWS Secrets Manager, and Google Cloud Secret Manager. A provider record could be created for each, and its health could be checked, and every `secret://` reference through it failed with a configuration error that named no alternative. All four are built now, and the catch-alls are gone, so a new kind does not compile until it has a backend. Azure (`crates/hub/src/azure.rs`) mints a client-credentials token for `https://vault.azure.net/.default` and reads `GET /secrets/<name>[/<version>]?api-version=7.4`, accepting both `#name` and `#/name` for a JSON secret. AWS (`crates/hub/src/aws.rs`) signs a single `GetSecretValue` POST with SigV4 written over `aerie_policy::hmac`, with the request head built by hand so the signed list and the sent list cannot disagree, and a pinned chain signature computed by Python's `hmac` rather than by this code. Google Cloud (`crates/hub/src/gcp.rs`) signs an RS256 assertion with `ring`, which every binary already links through rustls, so no crate and no advisory was added. KeePass (`crates/hub/src/keepass.rs`) reads KDBX 4: header blocks, both HMAC keys, AES-256-CBC, the gzip stream, the inner header, and the ChaCha20 protected stream in document order, with the derivation on a blocking thread because Argon2 is deliberately slow. Three traps were found by tracing the format against an independent implementation: the AES key is `SHA256(master_seed ‖ transformed)` while the block HMACs are keyed by the transformed key, so using one for both decrypted nothing and still verified every block; the KDF is named by `$UUID` inside the parameters, not by a block, so a parser that looked for a block found AES-KDF with no rounds in every database; and a base64 decoder that emits a byte without masking its accumulator overflows a `u32` after five bytes, which turned a 256-byte signature into garbage in two separate files. KeePass also proves less than the others for free: a health check reads the signature and the version without spending the derivation, because in a 4.0 file the derivation cannot tell a wrong password from a careful forgery, so the payload HMAC names both possibilities in one sentence. 37 backend tests and 12 resolver tests, and a KeePass fixture written by `pykeepass`, not by this parser. | 7.21, 7.49.170 |
| 199 | The parser verified a KDBX 4.1 header HMAC and nothing could prove it, because the only fixture was a 4.0 file. | `crates/hub/src/keepass.rs` checks the header HMAC when the header's minor version is 1 or more, and every fixture in the tree came from `pykeepass`, which writes 4.0 only — so the branch that a forgery has to get past was tested by reading the code and never by reading a file, and the plan said so rather than claiming a test it did not have. `crates/hub/testdata/test-4.1.kdbx` closes it: the 4.0 fixture with the minor version set to 1 and both trailing values recomputed over the new header, which means the SHA-256 and the HMAC are values this workspace did not produce. The derivation and the HMAC were computed in Python (`argon2.low_level.hash_secret_raw` and `hmac`), and `pykeepass` opens the result, so the file is valid to another implementation. Two tests: the 4.1 database returns exactly the entries the 4.0 one does, and a header edited with its hash recomputed — what an editor who knows the format would do — is refused by the HMAC and named as such. | 7.21, 7.49.171 |
| 200 | The check that refuses a damaged table row had no test of its own, so the rule could stop working and the next run would still print that every row was fine. | §7.49.156 added `table_problems` to `scripts/check-findings.py`: it finds the header of each table, counts the cells a row renders as, and fails with the file and the line. Nothing proved it. A checker with no test is a checker that reports what it happens to see, and the failure mode is silent — it printed a sentence about every row only because the files were clean. `--self-test` writes two temporary files, one with a pipe escaped as `\|` and one with a bare pipe that ends a cell, and asserts that the first reports nothing, the second reports once, and the report names line 3. The gate runs the self-test before the real check, so the rule is proved on every run rather than only when a row happens to be damaged. | 7.49.156, 7.49.172 |
| 201 | A capture was visible only on the terminal of the machine that captured it, so nobody else in the fleet could see that a screen was being read. | §7.49.160 gave every capture a consent and a line, and both are on the machine: the consent is a file beside the data directory and the line goes to the terminal of the person who ran the command. The Phase 4 row said the rest was "the banner in the interface, which needs a live-state channel from the agent", and the obvious way to build that channel is wrong: the capture is its own process, and a second connection from it would **replace** the agent's session, because the hub keeps one per machine (`a_second_session_replaces_the_first`) — an announcement about a screenshot would disconnect the agent serving that machine. So the two processes talk through a file. The capture writes `capture-state/<pid>-<kind>-<start>.json` (mode `0600`, written before anything is read) carrying the kind, the account, the start, and the consent's end; the agent reads that directory every two seconds and sends `capture.state` (protocol 2.3) once for each capture that started and once for each that ended; the hub holds the entries in memory keyed by machine and forgets them when the session closes, because a capture is a fact about a live process and a row would outlive both. The banner is a `/admin/captures` read and `CaptureBanner.vue`, and it polls — the one read on that surface that does, because a banner that appeared when a page was opened is a report about the past. The record names its process, so a capture that was killed clears itself on the next poll instead of waiting for its consent to run out. 5 registry tests, 5 record tests, an agent frame test, a hub session test that also proves a closed session takes the banner with it, a route test that proves no content field is in the body, and 6 banner tests including one that it has no input and no button. | 7.34, 7.49.160, 7.49.173 |
| 202 | A consent was a standing permission that no capture ever asked about again, so the twenty-fourth day of a record looked exactly like the first. | §7.49.160 gave every capture a consent record and a line; the owner decision of 2026-11-02 asked for an indicator **and** a confirmation. The banner is the indicator (§7.49.173) and the confirmation was not built, so a capture found a live record and read. `crates/agent/src/consent.rs` now asks the person at the machine, on `/dev/tty` and not on standard input, before anything is read: the answer is exactly `yes` in any case, `y` and a blank line and an end of file are refusals, and the question waits thirty seconds and then refuses rather than waiting for somebody who walked away. The record is checked first, because a confirmation cannot replace the permission. With no controlling terminal there is nobody to ask, so the capture refuses unless `--yes` was given, and every accepted confirmation is audited as `capture.confirmed` with the kind, the account, the expiry, and the source — `terminal` or `flag` — because a person who typed yes and a person who wrote `--yes` in a crontab are not the same act and an owner needs to tell them apart. `--yes` was added to the five capture commands, the check scripts pass it, and `capture-check.sh` now proves the refusal for the case that does not. ADR 0020 records the decision, the alternatives (`y`, a default yes, an environment variable instead of a flag), and the limit: this is a control against a capture nobody meant to take, not against somebody who can run as this account. | 7.21, 7.49.174 |
| 203 | A federation query decoded on SQLite and failed on Postgres, so the smoke run stopped at a peer's review list. | `aerie_store::federation::outbound` selected `r.peer_job_id IS NOT NULL AS answered` and read the column as `i64`. In SQLite that expression is a `0` or a `1` and the read works; in Postgres it is a `BOOLEAN`, and the row fails with `mismatched types; Rust type i64 is not compatible with SQL type BOOLEAN` — a storage error, in the middle of a peer's review list, in the one step of the gate that runs a real server with real queries rather than the schema and two hand-picked tests. The expression is now `CAST(CASE WHEN … THEN 1 ELSE 0 END AS BIGINT)`, which is standard SQL and yields an integer in both dialects, and `the_outbound_list_decodes_on_postgres` is the test the Postgres run now covers. Two shared-database races were found by writing it: `bootstrap_owner` creates the one default workspace, so a second call cannot succeed, and both tests that need an actor now read the owner the other one wrote instead of failing on a constraint that is doing its job. | 7.33, 7.49.175 |
| 204 | The only way to add a secret provider was a command line on the hub's machine, and the reason was a write the admin surface refuses. | Phase 4's row stayed `partial` for this: every backend was built and a provider could be added only by typing a long `aerie-hub secret add` where the hub runs. The refusal was right — a tab that could add a provider could point every later request at somebody else's host — so the answer is not to trust the tab but to move the consent. `aerie-hub secret setup-token <name> --kind <kind>` prints one value once; `secret_setup_tokens` (migration `0082`) holds its SHA-256, the provider and the kind it may create, its expiry, and whether it was spent. `POST /admin/providers` is the single write on the HTTP admin surface and requires the admin key and `X-Aerie-Setup-Token`; the spend is one conditional `UPDATE` (`… used_at IS NULL AND expires_at > $4`), so two tabs submitting at once cannot both succeed, and the token lives five minutes. The credential is sealed with the hub's master key before the row is written (a hub with no key refuses rather than making one, which would orphan every sealed credential it holds), and the answer carries the provider's public fields and never the credential. `ProviderForm.vue` sits behind an "Add a provider" button, cannot be sent without a token, and wipes its copy of the credential when the hub accepts. 6 store tests, 3 route tests that include a token for another provider, a body that is not a provider, and a second use of the same token, and 5 UI tests including one that the form is not on the page until it is asked for. ADR 0021 records the decision and why the tab is still not trusted. | 7.49.118, 7.49.128, 7.49.176 |
| 205 | A new hub could not be made useful without reading the documentation and typing three commands in the right order. | `aerie-hub store init --owner … --password-stdin` made the account, and `AERIE_BASE_URL`, `AERIE_MODEL`, and a key on standard input made the endpoint — three facts a person had to find, in an order the documentation knew. The provider table has existed since migration `0066` and nothing outside the command line had ever written a row. The wizard is the first run: with no owner, the hub prints one token at startup (`setup_tokens`, purpose `first-run`, migration `0083`, SHA-256 only, single use, five minutes), and `GET`/`POST /setup` take the owner, the password, an optional workspace, and an optional provider. The route checks everything that needs no write before it spends the token, so a mistyped endpoint costs a correction rather than a restart — the defect the first version had, where a bad provider kind left the owner written and the page closed. The provider it writes is the installation's (`owner_user_id IS NULL`), its credential is sealed with the hub's master key, and `store_provider_config` makes the chat path answer with it when the environment names none. `ui/src/views/SetupView.vue` is the page, and the route is the one screen the nav does not link. 6 module tests, a route test that proves no token is 401 and a spent token is refused after an owner exists, 4 page tests, and the owner/provider checks in each. ADR 0022 records the trust: whoever can read the hub's terminal may set it up, and nobody else. | 7.49.9, 7.49.177 |
| 206 | Two tests waited a guessed delay and asserted something about the world afterwards, so a loaded machine could fail them without a defect existing. | §7.49.143 and §7.49.154 recorded the same class three times, and this row is the sweep the plan asked for. `broker::tests::a_quarantined_instance_refuses_immediately` slept 250 ms for a 200 ms window and then asserted the window had passed: a 50 ms margin on a scheduler, which is a guess and not a check. It now polls for the end of the quarantine with a five-second deadline and fails naming the window, so a slow machine produces a clear failure only if the broker never releases. `hold::tests::a_wait_ends_at_the_release` slept 700 ms to assert the waiter had *not* finished, which is a negative assertion that needs some time — 500 ms with a message that says what it means, because the property is "a release ends it and nothing else does". The other two sleeps that a scan found in tests are poll loops with a deadline (a federation send, a child reap), which is the shape the rule asks for. CONTRIBUTING.md now names the rule: assert the property the code promises, not a sample of it. | 7.49.143, 7.49.154, 7.49.178 |
| 207 | Every peer was held to one fifteen-minute deadline, so a quick peer that stopped answering went silent for a quarter of an hour and a slow one was reported while it was working. | §7.49.151 built one deadline for the whole federation and named a per-peer deadline as the next step. `peer_hubs.deadline_secs` (migration `0084`) carries one now, defaulting to the 900 every peer had, so an existing pairing behaves exactly as it did; `peer pair --deadline` sets it at the exchange and `peer deadline <peer> --seconds` changes it later, both audited (`peer.paired` gains the value, `peer.deadline` is new). `federation::overdue` compares each request against the peer that owns it (`j.created_at <= $1 - p.deadline_secs`) and returns the deadline it used, so the report names the peer's own clock instead of the default. A deadline below the sweep's minute is refused, because a shorter one reports a request the next pass would have reported anyway. Two defects fell out of writing it: `peer overdue` computed the overdue list *after* its sweep, which marks what it reports, so the command printed "0 reported" over an empty list and showed nothing at all; and the test that pairs a second peer passed a name where `paired_by` is a foreign key. | 7.49.151, 7.49.179 |
| 208 | A test asked a job to time out in three hundred milliseconds and then asserted that it had, which a loaded machine can decide differently. | `runner::tests::a_timeout_kills_the_process` ran `tail -f` with a 300 ms limit and asserted `timed_out`. Under the full suite the run ended without the timeout — the streams closed first — and the assertion failed with nothing to say about why. The limit is one second, which is still inside a test and outside the range where a scheduler decides, and the assertion now carries the exit code, the signal, the duration, and the chunk count, so the next occurrence says what happened rather than that something did. This is the same class as §7.49.178, found after that sweep because the sweep looked for `sleep` and this was a short `timeout`. | 7.49.178, 7.49.180 |
| 209 | The helper four runner tests used to read a job's output read whatever happened to be queued, so a loaded machine made a job that printed look like one that printed nothing. | `collected` drained the sink with `try_recv` in a loop. The chunks are forwarded by the reader task, which can still be finishing when the process exits, so under the full suite `a_descriptor_secret_reaches_the_child_and_no_other_place` saw an empty string and failed with "the descriptor must carry the value: " and nothing after the colon. It now reads until the channel closes or is quiet for a hundred milliseconds, with a deadline so a leaked sender cannot hang a test. The failure this hides is the worst kind: a test that says the secret was not delivered when it was. | 7.49.178, 7.49.181 |
| 210 | Grant usage answered "how much of this grant is left" and could not answer "who spent another person's tokens this month, and on what". | `grant_usage` is a running total per grant and per day, so the caller, the provider, the model, and the second of each call are gone by the time it is written. That is the question the threat model raises as a cost dispute, and the Phase 13 row named its absence. `cross_user_calls` (migration `0085`) is one row per charged call — grant, caller, provider identifier and name, model, day, second, tokens, and cost — written in the same transaction as the total it belongs to, so a charge refused for passing a cap leaves neither behind. `grants::charge` takes a `Call` rather than four loose numbers, and the one caller in `provider.rs` names the caller from the gate, the provider from the permit, and the model from the config. `grants::reconcile` groups a month by caller, provider, and model, and `aerie-hub provider ledger --month YYYY-MM` prints it, defaulting to this month. The month filter was wrong on the first try: `next_month` split `YYYY-MM-01` with `split_once` and read `11-01` as the month, which parsed as January and made every reconciliation empty — the test found it, and there is now a test for the helper too. 2 store tests and 1 CLI test. | 7.49.130, 7.49.131, 7.49.182 |
| 211 | A provider that needs no API key could not be configured, and a remote one without a key was accepted and failed an hour later. | `aerie_llm::Config::validate` refused an empty key for every endpoint, so a local Ollama — which authenticates nothing on loopback — could not be used at all, and the first-run wizard accepted the empty key and left a hub that started with no provider and said so in a log. The rule is the transport and not the credential: a request that never leaves the machine has nothing for a key to protect, so an empty key is allowed exactly where the URL is loopback and refused everywhere else with a sentence that says which. The client also omits the `Authorization` header rather than sending an empty bearer, because a local server that logs headers would otherwise show a credential on every call. The wizard runs the same `validate` before it spends its token, so the person setting the hub up hears about it while they are on the page. 1 client test over the three loopback spellings and both refusals, and 1 wizard test that refuses a remote provider with no key while accepting a loopback one with none. | 7.49.177, 7.49.183 |




































#### 7.49.3 Rules a later phase must not undo

1. A job is an argument vector. A shell string goes to the classifier as a string and is R3 by default.
2. A refusal writes nothing. Do not add a `denied` row as a convenience.
3. The environment is cleared before the job starts. A new variable is a new leak.
4. The process group is set before the spawn, not after. A cancel that races the spawn must still kill the tree.
5. A file write holds the lock across the hash check and the rename. A check outside the lock is not a check.
6. A secret prints once. A second plaintext can only come from a rotation.
7. Standard output is data. A new log line goes to standard error.

#### 7.49.4 Open items this work created

- Orphan detection is not done. A job that daemonises escapes the process group.
- The runner writes no audit row yet. The job table records the attempt; the chain does not.
- `allowed_roots` is validated but not enforced. The file operations take any path, because the caller that supplies a path does not exist yet.
- The output spill file is not fsynced before the row that points at it commits. A crash can leave a row that points at a short file.
- The 64 MiB cap is fixed. A user cannot raise it per job.
- A job over the transport is not implemented yet. The hub accepts `heartbeat` and drops every other family with a warning, so the session is alive but carries no work.
- The receipt frame is the one frame that is not an envelope. A second such frame would need the same care, so add a family to the protocol instead when the payload holds no secret.

#### 7.49.5 Decision: two hash functions, chosen by entropy

A machine secret and an enrolment token are 32 random bytes from the operating
system. A stored hash of such a value cannot be attacked by guessing, so the only
job of the hash is to be one way and fast. SHA-256 does that.

A password is chosen by a person, so an attacker can try a dictionary. Argon2id
makes each try expensive. That is the only case in Aerie that needs it.

The rule: if the plaintext came from the operating system, hash it with
SHA-256; if a person typed it, hash it with Argon2id. Never the other way round,
because a fast hash on a password is a break and a slow hash on a secret is a
cost with no benefit.

#### 7.49.6 Resolved: the orphan enrolment

The open item from the first transport slice is closed. Three changes did it.

1. **The attempt identifier.** The agent keeps a random 16-byte value in
   `enrolment-attempt` in its data directory, mode `0600`, and sends it in the
   enrolment credential: `Aerie-Enrol <token>:<attempt>`. The hub stores it on
   the machine row.
2. **The reclaim.** When the token is already spent, the hub looks for a machine
   that the same attempt created and that is still `pending` with no
   `last_seen`. Inside a 300-second window it rotates the secret, returns the
   same machine row, and the retry continues. Outside the window, or from a
   different attempt, the answer is the same refusal as an unknown token.
3. **The status split.** A new machine is `pending`. Only a session that arrives
   with a machine secret makes it `active` and updates `last_seen`, so an
   enrolment that nobody confirmed is visibly different from a machine in use.

Two rules make it safe. The reclaim rotates the secret, so a retry cannot leave
two live keys. The reclaim refuses a row that has ever been seen alive, so a
machine in service is never silently re-keyed.

The first attempt at this derived the attempt from the token and the host name.
It failed in the end-to-end test: the agent read the `HOSTNAME` environment
variable, which was unset in a non-interactive shell, and the test client read
the kernel name. The lesson is in 7.49.2: an identity that two processes must
agree on has to be stored, not inferred.

`machine prune --older-than <secs>` revokes what is left: a machine that
enrolled and never connected. `machine list` shows the status, so an operator
sees a `pending` row before it becomes a puzzle.

#### 7.49.7 A job crosses the session

The Phase 1 acceptance criterion is met: `aerie-hub run --machine <id> -- uname
-a` prints the output from an enrolled machine.

The path is:

1. `aerie-hub run` classifies the vector with the same policy bundle, refuses an
   approval class, and writes a `queued` row.
2. The listener, on a 200 ms tick, asks the store for the oldest queued job for
   that machine and sends `job.start`.
3. The agent splits the socket, spawns the job in its own task, and streams
   `job.started`, `job.output`, and `job.exit`. A long job does not stop the
   heartbeat.
4. The listener stores each chunk through the same hybrid path that a local run
   uses and records the exit.
5. The command polls the row, prints the tail, and exits with the job status.

Three things this shape gives away, all recorded:

- The command and the listener must share one store. That is true for a
  single-owner install and false for a remote command line. A later phase needs
  an authenticated control channel for a remote client.
- A cancel is not implemented. The agent logs `job.cancel` and does nothing, so a
  long job runs to its timeout.
- Output ordering across the two streams is by the agent's counter, and the hub
  does not check for a gap yet. The protocol carries the counter for that
  purpose.

#### 7.49.8 A cancel crosses the session

`aerie-hub cancel <job>` sets a flag on the job row. The listener sends one
`job.cancel` per request and clears the flag. The agent looks the job up in its
running set, flips a watch channel, and the runner kills the process group. The
agent's row records `cancelled`; the hub records `cancelled` too, because the
exit carries a signal.

Verified by hand: a `tail -f` job was cancelled after 25 seconds, the agent
logged `landed: true`, the process group died with signal 9, and the waiting
`run` command reported a cancellation and exited non-zero.

Two things this slice got wrong first, both now fixed:

- A timeout and a cancel both recorded `cancelled`. A hung job and a deliberate
  stop are different facts, so a timeout is now `failed`.
- A cancelled job surfaced as `policy_denied` at the command line, which blamed
  the policy for a user action. `AerieError::Cancelled` exists for this.

What is still missing: a Ctrl-C in `aerie-hub run` does not request a cancel, so
the job keeps running until the timeout. The `cancel` command is the way.

#### 7.49.9 The egress baseline

A job now starts inside a fresh network namespace that holds only loopback. The
wrapper is `unshare --net --map-root-user --` for a normal user and
`unshare --net --` for root.

The probe is the part that makes it a control. `unshare` returning success only
says that the namespace was created. The probe re-execs the agent binary inside
the namespace with a hidden `egress-probe` subcommand, which tries one TCP
connect: a failure is isolation, a success is the opposite. The result is cached
for the life of the process.

When the mode is `netns` and the probe fails, every job is refused. `egress:
"off"` exists for development, is logged at start, and is the operator's
decision rather than a silent fallback.

Evidence from this machine:

- `aerie-agent egress-probe` outside a namespace: connects, exits non-zero.
- `unshare --net --map-root-user -- aerie-agent egress-probe`: exit 0.
- A Python connect inside the namespace: `Network is unreachable`; the same code
  outside: connected.
- `aerie-hub run --machine <id> -- uname -a` with `egress: netns`: output
  returned, `network_policy` recorded as `none`.

Two defects found while building it:

- The probe passed `--egress-probe`, but the CLI declares a subcommand, so the
  child exited with a usage error. The probe reported "exit status 2", which is
  exactly the kind of failure that a weaker check would have read as isolation.
- The chunk counter only advanced when a sink was attached, so a local run
  reported zero chunks while storing the output. The counter is now the job's
  own counter, which is also what the hub needs for gap detection.

Still open: the nftables rule set inside the namespace, and an allowlist policy
that opens one host and port for the jobs that need it. Both are Phase 2.

#### 7.49.10 The provider request broker

The audit item that could not wait for Phase 3: fan-out starts in Phase 1, so the
stampede was already possible.

`crates/hub/src/broker.rs` holds one slot per provider instance, keyed by the
provider name and the stored key identifier, never by the key. Each slot has a
semaphore of one and a token bucket.

- The semaphore serializes admission. Without it, several workers each see spare
  capacity and fire at once, the provider answers with synchronized 429
  responses, and the whole key pool enters quarantine together.
- The token bucket paces the calls to the rate the instance claims. The bucket is
  the local authority. A 429 adjusts it and quarantines one key.
- A queue bound turns a stampede into a fast failure. A caller that would wait
  longer than the bound gets `AerieError::Busy`, a new code, and can choose
  another instance or another model. An unbounded queue is how a slow provider
  becomes a hung conversation.
- A quarantined instance refuses immediately. Waiting for a quarantine to decay
  is worse than telling the caller to route elsewhere.

The token wait runs while the gate is held, so the interval between two calls is
the pace whether or not the provider allows concurrency.

No caller yet: the provider client is Phase 3. The module allows dead code as a
whole, with that reason written at the top of the file, and seven tests exercise
it until the client lands.

#### 7.49.11 Output numbering is per stream, and a gap fails the job

The first version numbered chunks on one counter across both streams. That is
wrong: the store refuses a chunk that skips a number, and two interleaved
streams cannot promise contiguity on a shared counter. A job that wrote to stdout
and stderr would have had its second chunk refused and would have failed for no
reason. Numbering is per stream now, which also matches the primary key of
`job_outputs`.

Gap handling has three layers:

1. The store refuses a chunk that is not the next number for its stream.
2. The hub turns that refusal into a mark on the job and a log line, and keeps
   the session. One lost chunk must not take the fleet link down.
3. At exit the hub checks both streams for missing numbers and treats a marked
   job as incomplete. A clean exit code with lost output is recorded as
   `failed`, because the record must not claim a complete run.

Migration 0007 adds `jobs.output_gap`.

#### 7.49.12 The admin channel

`aerie-hub run` and `aerie-hub cancel` no longer open the database. They send one
JSON request to a Unix socket in the data directory, mode `0600`, and read one
JSON response.

- The socket is the listener's, so the store stays private to the process that
  owns it.
- One request and one response per connection. The only thing a caller receives
  is a job identifier or a status: no secret, no path from the host.
- `run` polls `job_status` over the channel every 100 ms, prints the tail, and
  exits with the job status. `cancel` sends one request.
- A refusal crosses as a code and a message. The caller rebuilds the same error,
  so the exit code and the log line are the same whichever side refuses.

Verified by hand against a live listener and agent: `uname -a` returned its
output, a destructive vector was refused at queue time with one prefix, and a
`tail -f` job was cancelled through the channel and landed as `cancelled`.

Still local. A command line on another host needs the authenticated API, which is
the OpenAI-compatible surface in Phase 5 plus its admin routes.

#### 7.49.13 The host name comes from the kernel

The agent read `HOSTNAME` for the hello frame and the store read it for the local
machine row. A service and a non-interactive shell do not set it, so the fleet
view showed `unknown` for a machine that was working. `aerie_core::host` asks the
kernel through `rustix::system::uname`, falls back to `COMPUTERNAME` on Windows,
and returns an error rather than a placeholder when neither works.

This is also why the enrolment attempt identifier no longer derives from the host
name: an identity that depends on the environment is not an identity.

#### 7.49.14 The Windows build

The first cross-compile of the workspace for Windows failed, and the reason is
worth keeping: the agent's runner called `kill_group` unconditionally, and the
function existed only under `cfg(unix)`. The workspace had never been built for
Windows, so nothing noticed.

The fix is a Windows tree kill: the child gets `CREATE_NEW_PROCESS_GROUP`, and a
cancel or a timeout calls `taskkill /PID <pid> /T /F`. It is the platform's way
to reach a grandchild; the group flag alone does not.

The admin channel's request handlers are now `cfg(unix)`, because the socket is.
On Windows the command line reports that the channel needs a Unix host instead of
compiling code that cannot run.

The installer path is [docs/operations/windows-installer.md](../operations/windows-installer.md):
a two-stage container builds the binaries with mingw and compiles the Inno Setup
script under Wine. A build produces `dist/windows/aerie-<version>-setup.exe`, and
this machine produced one.

What the installer is not: the Windows agent refuses every job, because egress
isolation is a Linux namespace; it has no service wrapper; the artefact is
unsigned. The installer is honest about the first two in the documentation and
the third in the release gate.

#### 7.49.15 Linux packages

Three artefacts, built in one container from one release build, so the `.deb` and
the RPM cannot drift:

- `aerie_<version>_amd64.deb`, assembled with `dpkg-deb --root-owner-group`,
  because the build user is not the `aerie` user the package creates;
- `aerie-<version>-1.<dist>.x86_64.rpm`, from `rpmbuild` on a Fedora base,
  because the `%systemd_*` macros live there;
- `aerie-<version>-linux-x86_64.tar.gz`, with the units, `install.sh`, and
  `SHA256SUMS`.

Both packages create the `aerie` user, the state directories at `0700`, and
`/etc/aerie` at `0750 root:aerie`, then register the units and start neither. The
hub needs `store init` and the agent needs enrolment; a unit that starts and fails
hides the real first step.

The data directory is never removed, not even by `dpkg --purge`. It holds the
database and the sealed keys, and a package has no way to know whether a copy
exists elsewhere.

The systemd units are hardened: `NoNewPrivileges`, `ProtectSystem=strict`,
`ProtectHome`, `PrivateTmp`, a `RestrictAddressFamilies` list that is as short as
the work allows, an empty `CapabilityBoundingSet`, and `MemoryDenyWriteExecute`
on the hub. The agent keeps `RestrictNamespaces=user net`, because a job runs in
its own network namespace; when a host forbids user namespaces the probe fails
and the agent refuses every job rather than running without isolation.

Verified: the `.deb` control and file tree, the maintainer scripts, the RPM file
list and scriptlets, and the archive's checksums and `install.sh --dry-run`, which
printed every command and changed nothing.

#### 7.49.16 macOS is a package, not a disk image

A `.dmg` carries no install logic: it is a disk image for dragging an application
into `/Applications`. Aerie on macOS is two daemons, a service user, two launch
daemons, and a state directory with a fixed mode. That needs a `.pkg`, which runs
scripts and installs outside the application bundle.

The scripts exist and have never run, because `pkgbuild` is an Apple tool and
there is no honest way to produce a `.pkg` on Linux. `.github/workflows/macos.yml`
is the test, and it is dispatched by hand for the same cost reason as the other
workflows. Until it runs, this section describes intent, not a result, and the
operations document says so at the top.

The `.dmg` becomes right when the desktop app exists: an `.app` bundle is
something a person expects to drag.

## 8. Data model

```sql
users(id, username, password_hash, role, disabled, created_at)  -- v1: exactly one row, role='owner'
workspaces(id, name, is_default, created_at)                   -- v1: exactly one default row
setup_state(id, step, completed_at, completed_by)              -- one row; setup is a one-time path
policy_bundles(id, name, version, manifest_sha256, status, applied_at, applied_by)
prompt_bundles(id, name, version, manifest_sha256, status, applied_at, applied_by)
runs(id, conversation_id, policy_bundle_id, policy_bundle_version, policy_bundle_sha256, prompt_bundle_id, prompt_bundle_version, prompt_bundle_sha256, created_at)
hub_keys(key_id, role, public_key, private_key_encrypted, valid_from, valid_until, revoked)
key_versions(id, key_class, version, wrapped_key, state, created_at, retired_at, revoked_at)
key_envelopes(id, method, label, kdf, kdf_params, salt_hex, wrapped_key, verifier, created_at, last_used_at, revoked_at)
passkey_credentials(id, credential_id, label, rp_id, cose_key_hex, alg, sign_count, backup_eligible, created_at, last_used_at, revoked_at)
passkey_challenges(challenge_hex, purpose, issued_at, expires_at, consumed_at)
sealed_secrets(id, purpose, key_class, key_version, ciphertext, created_at)
project_bindings(id, scope_type, scope_id, project_id, locked, reason, created_by, created_at, expires_at)
project_fit_decisions(id, project_id, conversation_id, task_id, tool_invocation_id, category, verdict, signals_json, action, switched_to_project_id, reason, decided_by, decided_at)
project_fit_preferences(id, project_id, category, decision, scope_type, scope_id, reason, created_by, created_at, expires_at)
projects(id, name, slug, color, description, is_default, provider_defaults_json, allowed_provider_ids_json, allowed_key_ids_json, budget_month_usd, budget_day_usd, alert_percent, domain_pack, roots_json, sandbox_profile, latency_class, routing_mode, artifact_subdir, env_json_encrypted, mail_account_id, calendar_account_id, fit_check_enabled, created_at, archived_at)
user_sessions(id, user_id, token_hash, expires_at, created_at, last_used_at)
setup_state(id, step, completed_at, completed_by)
providers(id, name, kind, base_url, extra_headers_json, timeout_ms, max_concurrency, enabled, scope_type, scope_id, created_by, created_at, updated_at)
provider_keys(id, provider_id, label, key_hash, key_encrypted, scope_kind, project_id, rate_limit_per_min, daily_quota_tokens, monthly_quota_tokens, last_used_at, quarantined_until, revoked_at, created_at)
provider_models(id, provider_id, model_id, display_name, context_window, supports_tools, supports_vision, supports_reasoning, input_price_per_million, output_price_per_million, cached_input_price_per_million, cost_tier, discount_percent, discount_ends_at, free_quota_json, quota_reset_at, price_source, price_confidence, is_local, latency_class, quality_score, enabled, fetched_at)
provider_roles(provider_id, planner_model, worker_model, utility_model, routing_policy, monthly_budget_usd)
deferred_tasks(id, queue, task_class, input_ref, deadline_class, deadline_at, cost_ceiling_usd, preferred_tier, status, attempts, result_ref, created_by, created_at, started_at, finished_at)
domain_packs(id, pack_id, name, version, description, manifest_signature, key_id, enabled, installed_at)
task_types(id, pack_id, type_id, name, evidence_rules_json, enabled)
plugins(id, plugin_id, kind, name, version, publisher, manifest_sha256, signature, key_id, permissions_json, enabled, verified_publisher, installed_at, updated_at)
plugin_permissions(plugin_id, permission_type, value, granted_by, granted_at)
plugin_tools(plugin_id, tool_name, schema_json, enabled)
connectors(id, name, kind, base_url, host_allowlist_json, secret_ref_id, response_schema_json, enabled, created_by, created_at)
secret_requests(id, job_id, bot_id, task_id, machine_id, name, purpose, scope, duration_secs, status, requested_at, decided_at, decided_by, lease_id, reason)
routing_decisions(id, conversation_id, request_id, task_class, candidates_json, chosen_model, reason, estimated_cost_usd, actual_cost_usd, outcome, created_at)
model_preferences(id, scope_type, scope_id, task_class, current_model, proposed_model, decision, reason, created_by, created_at, expires_at, revoked_at)
downgrade_suggestions(id, conversation_id, task_id, step_id, task_class, current_model, proposed_model, estimated_saving_usd, risk_note, status, decided_by, decided_at, preference_id)
subtasks(id, parent_conversation_id, parent_task_id, kind, model, tool_subset_json, input_ref, output_schema_json, status, attempts, cost_usd, started_at, finished_at, error)
capture_sessions(id, machine_id, conversation_id, user_id, scope, window_title, max_captures, used_captures, expires_at, status, revoked_at)
persistence_changes(id, machine_id, path, diff, base_sha256, new_sha256, backup_path, reason, approval_id, status, reverted_at, created_at)
api_keys(id, user_id, project_id, name, key_hash, key_prefix, allowed_models_json, allowed_machine_ids_json, rate_limit_per_min, enabled, created_at, last_used_at, revoked_at)
machines(id, name, hostname, os, arch, agent_version, labels_json, status, last_seen, enrolled_by, created_at, revoked_at)
enrollment_tokens(id, token_hash, hint, expires_at, created_by, used_at)
machine_secrets(machine_id, secret_hash, created_at, rotated_at)
policies(id, scope_type, scope_id, mode, rules_json, path_roots_json, protected_paths_json, updated_by, updated_at)
capability_grants(id, scope_type, scope_id, capability, enabled, limits_json, updated_by, updated_at)
security_profiles(id, machine_id, name, sandbox_level, egress_mode, egress_allowlist_json, read_only_system, no_new_privs, created_at, updated_at)
sandbox_rule_sets(id, name, profile, version, description, created_by, created_at)
sandbox_rules(id, rule_set_id, rule_id, group_name, title, description, floor, default_state, platforms_json, backends_json, risk_note, test_fixture_ref)
sandbox_assignments(id, rule_set_id, scope_type, scope_id, rule_overrides_json, updated_by, updated_at)
sandbox_enforcement(machine_id, rule_set_id, rule_id, state, backend, reported_at, details_json)
sandbox_changes(id, rule_set_id, scope_type, scope_id, actor_user_id, diff_json, approval_id, applied_at, reverted_at)
conversations(id, user_id, project_id, parent_id, title, planner_model, worker_model, created_at, updated_at)
messages(id, conversation_id, role, content_json, tool_call_id, model, routing_decision_id, tokens_in, tokens_out, cost_usd, created_at)
inbound_messages(id, conversation_id, client_message_id, user_id, text, attachments_json, mode, state, revision, turn_id, delivered_at, created_at)
turn_states(id, conversation_id, turn_id, state, safe_point, pending_tool_calls, started_at, stopped_at, stop_scope)
message_receipts(client_message_id, conversation_id, revision, state, received_at)
tool_invocations(id, conversation_id, project_id, message_id, name, arguments_json, result_json, status, started_at, finished_at, approval_id)
jobs(id, machine_id, project_id, conversation_id, kind, command, cwd, env_json, status, exit_code, signal, requested_by, started_at, finished_at)
job_outputs(job_id, seq, stream, data, data_len, spill_path, spill_offset, chunk_sha256, created_at)  -- see 7.3 output storage
terminals(id, machine_id, conversation_id, shell, cwd, status, created_at, closed_at)
approvals(id, conversation_id, job_id, machine_id, action_hash, risk_class, action_json, status, approver_user_id, grant_nonce, grant_expires_at, decided_at, expires_at)
approval_grants(id, approval_id, action_hash, nonce, signature, expires_at, consumed_at)
hub_signing_keys(id, key_id, public_key, encrypted_private_key, role, valid_from, valid_until, revoked)
user_credentials(id, user_id, kind, public_key, credential_id, sign_count, created_at, last_used_at)
machine_trusted_approvers(machine_id, user_id, public_key, added_by, added_at, revoked_at)
job_security(job_id, risk_class, network_policy, egress_allowlist_json, sandbox_level, process_group_id, integrity_hash)
process_events(id, machine_id, job_id, pid, parent_pid, exe, command_hash, started_at, ended_at, long_lived, listening_ports_json)
egress_events(id, machine_id, job_id, destination, port, protocol, bytes_out, blocked, created_at)
persistence_events(id, machine_id, job_id, location, change_type, before_hash, after_hash, reverted, created_at)
agent_integrity(machine_id, binary_hash, service_hash, reported_at, status)
software_inventory(id, machine_id, name, version, publisher, source_url, artifact_sha256, signature_type, signing_key_fingerprint, scan_engine, scan_signature_age, scan_result, sbom_path, installed_by, approval_id, installed_at)
install_verifications(id, machine_id, artifact_sha256, source_url, steps_json, verdict, reasons_json, started_at, finished_at)
trusted_publishers(id, name, kind, key_fingerprint, key_expires_at, revoked, created_by, created_at)
release_keys(id, key_id, public_key, role, valid_from, valid_until, revoked, created_at)
audit_events(id, ts, actor_user_id, machine_id, action, detail_json, prev_hash, hash)  -- append-only; update and delete are refused by a trigger
mcp_servers(id, name, transport, command, url, env_json_encrypted, enabled, created_by)
mcp_tools(id, server_id, name, schema_json, enabled)
artifacts(id, project_id, conversation_id, name, mime, path, sha256, size, kind, capture_session_id, provenance_json, created_at)
squads(id, name, owner_user_id, workspace_path, wip_limit_per_role, monthly_budget_usd, created_at, archived_at)
bots(id, squad_id, name, role, conversation_id, default_project_id, allowed_project_ids_json, model_pin, capability_grants_json, budget_hour_usd, budget_day_usd, enabled, created_by, created_at)
bot_tasks(id, squad_id, task_no, title, description, state, owner_bot_id, verifier_bot_id, priority, blocked_reason, evidence_json, external_ref, created_at, started_at, finished_at)
bot_handoffs(id, task_id, from_bot_id, to_bot_id, scope, state_json, next_action, transcript_ref, created_at)
workspace_files(id, squad_id, path, version, sha256, author_bot_id, created_at)
workspace_locks(path, squad_id, owner_bot_id, expires_at)
routines(id, squad_id, name, prompt, scope_json, schedule_cron, timezone, budget_cap_usd, read_only, enabled, owner_user_id, created_at)
routine_runs(id, routine_id, idempotency_key, started_at, finished_at, status, tokens, cost_usd, actions_json, error)
lab_resources(id, name, kind, machine_id, labels_json, owner_user_id, snapshot_baseline, config_sha256, status, created_at)
lab_locks(resource_id, owner_bot_id, expires_at, purpose)
secret_refs(id, name, scope_type, scope_id, provider, provider_ref, allowlist_rule_id, created_by, rotated_at)
secret_leases(id, secret_ref_id, bot_id, task_id, job_id, purpose, scope, issued_at, expires_at, returned_at, consumed_at)
secret_providers(id, kind, name, auth_mode, config_encrypted, allowed_vaults_json, allowed_items_json, rate_limit_per_min, enabled, created_by, created_at, updated_at)
secret_provider_health(id, provider_id, checked_at, status, error_class, latency_ms)
injection_sessions(id, job_id, lease_id, method, target_fd, injector_session_id, status, started_at, finished_at)
setting_change_requests(id, conversation_id, bot_id, task_id, machine_id, setting_key, from_value, to_value, scope, expires_at, reason, fallback, status, decided_by, decided_at, reverted_at)
setting_values(id, scope_type, scope_id, setting_key, value, source, expires_at, updated_by, updated_at)
media_captures(id, machine_id, conversation_id, kind, device, starts_at, ends_at, status, artifact_id, consent_json, sensitivity, retained_until, deleted_at)
clipboard_events(id, machine_id, conversation_id, kind, sha256, size, sensitivity, artifact_id, created_at)
input_capture_sessions(id, machine_id, conversation_id, app_id, window_title, starts_at, ends_at, status, artifact_id)
workspace_usage(scope_type, scope_id, category, bytes, item_count, measured_at)
cleanup_proposals(id, conversation_id, scope_type, scope_id, plan_json, reclaim_bytes, status, decided_by, decided_at, expires_at)
cleanup_runs(id, proposal_id, started_at, finished_at, reclaimed_bytes, deleted_count, trashed_count, error)
trash_index(id, scope_type, scope_id, original_path, trash_path, sha256, bytes, expires_at, restored_at)
context_compactions(id, conversation_id, focus_hint, tokens_before, tokens_after, summary_json, created_at)
cleanup_preferences(id, scope_type, scope_id, category, decision, created_by, created_at, expires_at)
desktop_containers(id, machine_id, conversation_id, task_id, image_id, purpose, resources_json, egress_mode, state, lifetime_ends_at, idle_ends_at, created_by, created_at, destroyed_at)
container_images(id, name, variant, base_os, desktop, theme_profile, digest, size_bytes, min_resources_json, signature, key_id, sbom_ref, verified_at, enabled)
control_sessions(id, container_id, controller_kind, controller_user_id, started_at, ended_at, ticket_hash, state, handoff_note)
container_events(id, container_id, event, detail_json, actor_user_id, created_at)
resources(id, name, kind, owner_user_id, description, labels_json, protocol, port, sensitivity, acl_json, no_relay, deny, created_at)
machine_resources(machine_id, resource_id, claim_kind, evidence_ref, verification_status, last_verified_at, enabled)
resource_grants(id, resource_id, scope_type, scope_id, mode, purpose, created_by, created_at, expires_at, revoked_at)
resource_access_log(id, resource_id, machine_id, user_id, mode, target, started_at, ended_at, bytes_in, bytes_out, result, error_class)
mobile_devices(id, user_id, platform, app_version, device_model, os_version, push_token_hash, biometric_enabled, rooted_flag, last_seen_at, revoked_at)
device_actions(id, device_id, user_id, action, detail_json, risk_class, status, confirmed_at, result, created_at)
push_subscriptions(id, device_id, event_class, enabled, created_at)
mail_accounts(id, user_id, provider, address, auth_secret_ref, scopes_json, enabled, created_at, revoked_at)
mail_drafts(id, conversation_id, account_id, to_json, cc_json, bcc_json, subject, body_sha256, body_ref, attachments_json, status, created_by, created_at, approved_by, sent_at, message_id)
mail_sends(id, draft_id, approval_id, result, error_class, created_at)
calendar_accounts(id, user_id, provider, calendar_id, auth_secret_ref, scopes_json, enabled, created_at, revoked_at)
calendar_events_cache(id, account_id, external_id, start_at, end_at, timezone, attendees_json, organizer, updated_at)
scheduling_holds(id, account_id, start_at, end_at, expires_at, status, created_by)
booking_intents(id, conversation_id, merchant, item, quote_json, amount, currency, cancellation_policy, status, approval_id, confirmation_ref, created_at)
assistant_preferences(id, user_id, working_hours_json, buffer_minutes, max_recipients, outbound_disclosure, timezone, created_at, updated_at)
playbooks(id, name, version, description, manifest_signature, key_id, steps_json, checkpoints_json, enabled)
playbook_runs(id, playbook_id, version, conversation_id, task_id, state, current_step, started_at, finished_at, approved_by)
playbook_steps(id, run_id, step_no, state, evidence_json, approver_user_id, approval_id, started_at, finished_at, error)
fleet_controls(id, scope_type, scope_id, state, reason, set_by, set_at, resumed_by, resumed_at)
backup_jobs(id, kind, target, started_at, finished_at, status, manifest_sha256, size_bytes, verified_at, error)
restore_drills(id, backup_id, started_at, finished_at, status, audit_chain_ok, sample_artifact_ok, error)
memory_entries(id, scope_type, scope_id, kind, content, source_ref, author, confidence, expires_at, pinned, redacted, created_at)
memory_citations(entry_id, source_type, source_ref, quote)
notification_channels(id, user_id, kind, config_encrypted, enabled, created_at)
notification_rules(id, user_id, event_class, channel_id, quiet_hours_json, digest, enabled)
escalations(id, task_id, from_bot_id, to_user_id, context_bundle_ref, state, created_at, resolved_at, outcome)
policy_bundles(id, name, version, git_ref, manifest_sha256, status, applied_at, applied_by)
prompt_bundles(id, name, version, git_ref, manifest_sha256, status, applied_at, applied_by)
policy_replays(id, proposed_bundle_id, window_start, window_end, blocked_count, asked_count, result_json, created_at)
evidence_bundles(id, task_id, manifest_sha256, signature, key_id, size_bytes, created_at)
audit_exports(id, target, from_ts, to_ts, manifest_sha256, signature, created_at)
organizations_v2(id, name, slug, created_at, disabled)          -- Version 2 only
workspace_members_v2(workspace_id, user_id, role, created_at)   -- Version 2 only
provider_residency(id, provider_id, region, no_training, retention_hint, created_at)
eval_suites(id, name, domain_pack, cases_json, created_at)
eval_runs(id, suite_id, model, prompt_bundle_id, score, passed, result_json, created_at)
agent_threads(id, squad_id, subject, visibility, created_by, created_at, closed_at)
agent_messages(id, message_id, thread_id, from_kind, from_id, to_kind, to_id, msg_kind, priority, origin, reply_to, correlation_id, body, attachments_json, deadline, ttl, state, created_at, delivered_at)
agent_message_receipts(message_id, recipient_id, state, error_class, received_at)
message_grants(id, from_bot_id, to_scope, enabled, created_by, created_at, revoked_at)
schedules(id, name, project_id, target_kind, target_id, payload_json, spec_kind, spec_json, timezone, window_json, jitter_secs, max_runs, missed_run, overlap, priority, budget_cap_usd, latency_class, state, next_run_at, owner_user_id, created_at, updated_at)
schedule_runs(id, schedule_id, planned_at, started_at, finished_at, status, trigger_kind, result_json, tokens, cost_usd, error)
triggers(id, name, kind, project_id, owner_user_id, secret_hash, enabled, filter_expr, dedupe_key_expr, debounce_secs, rate_limit_per_min, source_allowlist_json, action_json, last_fired_at, created_at, revoked_at)
trigger_events(id, trigger_id, event_id, received_at, source, signature_valid, filter_result, dedupe_result, dispatched, error_class, payload_sha256)
external_integrations(id, kind, name, base_url, project_allowlist_json, project_denylist_json, credential_secret_ref_id, enabled, created_at)
external_write_log(id, integration_id, bot_id, task_id, operation, target, request_json, response_status, request_id, approval_id, created_at)
file_transfers(id, transfer_id, source_machine_id, dest_machine_id, path, size, mime, sha256, merkle_root, purpose, sensitivity, sender_key_id, signature, nonce, status, created_at, expires_at, completed_at)
transfer_chunks(transfer_id, idx, sha256, size, stored_path)
transfer_receipts(transfer_id, receiver_machine_id, sha256, signature, written_at)
transfer_trust(id, source_machine_id, dest_machine_id, allowed_roots_json, max_sensitivity, expires_at, created_by, created_at, revoked_at)
machine_signing_keys(machine_id, key_id, public_key, private_key_encrypted, created_at, rotated_at, revoked_at)
machine_endpoints(machine_id, kind, address, port, priority, enabled, verified_at)
hub_ca(id, name, cert_pem, encrypted_private_key, valid_from, valid_until, rotated_at, revoked_at)
machine_certificates(id, machine_id, serial, cert_pem, issued_at, expires_at, renewed_at, revoked_at)
connection_attempts(machine_id, endpoint_id, transport, peer_address, result, error_class, started_at, finished_at)
update_channels(id, component, channel, origin_url, pinned_key_id, allowed, created_at)
update_releases(id, channel_id, version, build_id, platform, arch, min_version, protocol_major, artifact_sha256, size, urls_json, sbom_ref, provenance_ref, rollout_percent, canary_group, notes_url, signature, key_id, published_at)
update_policies(id, scope_type, scope_id, component, channel, auto_update, maintenance_window_json, max_concurrent, requires_approval, updated_by, updated_at)
update_runs(id, machine_id, component, from_version, to_version, release_id, status, staged_path, started_at, finished_at, health_check, rolled_back, error)
settings(key, value_json)

-- Quality gate, unknown-failure lane, and learning loop (§7.39 to §7.42)
criteria_sets(id, project_id, version, content_hash, signed_by, signature, ratified_at, superseded_at)
criteria_items(id, criteria_set_id, criteria_id, title, positive_case, negative_case, path)
ac_gap_proposals(id, project_id, task_id, bot_id, proposed_criteria_id, text, reason, state, decided_by, decided_at, created_at)
state_machines(id, project_id, name, version, definition_json, content_hash, signature, created_at)
workflow_workflows(id, project_id, machine_id_ref, subject_kind, subject_id, current_state, criteria_hash, entered_at, attempt, budget_json, sla_due_at, updated_at)
workflow_events(id, workflow_id, seq, event_kind, payload_json, guard_name, guard_result, transition_number, actor_kind, actor_id, created_at)
workflow_activities(workflow_id, transition_number, activity, idempotency_key, result_json, completed_at)
path_policies(id, project_id, version, rules_json, content_hash, signed_by, effective_from, superseded_at)
evidence_bundles(id, workflow_id, commit_sha, criteria_hash, test_totals_json, acceptance_coverage, mutation_score, scans_json, path_policy_result, holdout_run_id, bundle_sha256, manifest_sha256, commit_status_verified, stored_path, created_at)
evidence_claims(id, workflow_id, bot_id, claim_kind, claim_json, match_result, matched_bundle_id, created_at)
holdout_runs(id, workflow_id, scenario_id, public_rows, result, promoted_at, created_at)
planted_reviews(id, workflow_id, seed, transform, defect_json, verifier_run_id, caught, finding_overlap_json, created_at)
reviewer_scores(route_id, model, family, recall_lower_bound, precision, seeds, window_start, window_end)
autonomy_ladders(route_id, clean_streak, s0_count, s1_count, recall_lower_bound, escaped_rate, model_fingerprint, gate_removed, changed_at)
failure_catalog(id, domain_pack, name, mechanism, first_seen_at, detection_rule, recovery_path, detector_id, postmortem_url)
unclassified_records(id, workflow_id, task_id, entry_reason, snapshot_path, snapshot_sha256, triage_run_id, decision, promoted_failure_id, frozen_at, resolved_at)
retrospectives(id, subject_kind, subject_id, window_start, finding_count, record_json, created_at)
guardrails(id, name, mechanism, kind, definition_json, sabotage_fixture_id, clean_fixture_id, fixture_pass, enabled, signed_by, signature, created_at, retired_at)
guardrail_fixtures(id, guardrail_id, kind, input_ref, must_trip, last_run_at, last_result)
guardrail_runs(id, guardrail_id, started_at, sabotage_tripped, clean_clean, alert_raised, error)
detectors(id, name, severity, condition_json, drill_last_passed_at, drill_result, noise_score, enabled)
detector_drills(id, detector_id, drilled_at, injected_condition, alert_seen, latency_ms)
alert_events(id, severity, detector_id, workflow_id, task_id, machine_id, state, notified_channels_json, acknowledged_at, resolved_at, created_at)
deadman_pings(pinged_at, target, result, error_class)
```

Add `api_requests(id, api_key_id, user_id, model, status, prompt_tokens, completion_tokens, started_at, finished_at, request_id)` for API usage and audit.

Output storage in v1:

- The first 256 KiB of each job stays in `job_outputs` as text, because the UI reads the tail often and a small row is cheaper than a file open.
- Beyond that, chunks go to a per-job file under `<data>/jobs/<job_id>/<stream>.log`, written as an append-only ring buffer capped by bytes and time. The row keeps `spill_path`, `spill_offset`, `data_len`, and `chunk_sha256`, and `data` is empty.
- A large build log then costs file space, not write-ahead log space. A 500 MB compile log in SQLite pays for itself twice: the WAL grows, and every checkpoint copies it again.
- The ring buffer keeps the newest bytes and a byte-accurate index, so the tail stays readable after a roll.
- A job summary, the exit status, and the hash of the whole stream are always kept, whatever the retention does to the bytes.
- Reading a spilled range is a seek plus a read, bounded by the same output API. The protocol does not change.

Constraints that the v1 schema enforces in the database, not only in code:

- One owner row. A trigger refuses a second insert.
- One default workspace. A second row with `is_default = 1` is refused.
- One active data key per class. A partial unique index refuses a second.
- A key version row is never deleted. A trigger refuses a delete.
- Audit rows are append-only. Triggers refuse `UPDATE` and `DELETE`.
- A passkey challenge is single use. The consume step updates only an unused, unexpired row.

Indexes: `jobs(machine_id, started_at)`, `job_outputs(job_id, seq)`, `messages(conversation_id, created_at)`, `audit_events(ts)`, `machines(status)`, `api_keys(key_prefix)`, `api_requests(api_key_id, started_at)`, `approval_grants(nonce)`, `egress_events(machine_id, created_at)`, `persistence_events(machine_id, created_at)`, `bot_tasks(squad_id, state)`, `routine_runs(routine_id, started_at)`, `external_write_log(integration_id, created_at)`, `file_transfers(dest_machine_id, created_at)`, `transfer_receipts(transfer_id)`, `update_runs(machine_id, started_at)`, `workflow_workflows(project_id, current_state)`, `workflow_events(workflow_id, seq)`, `evidence_bundles(workflow_id, created_at)`, `alert_events(severity, created_at)`.

Squad and workspace retention:
- Task board and decisions: keep.
- Transcripts: default 90 days.
- Routine runs: default 30 days.
- Evidence artifacts: default 90 days.

Retention:
- Job output default 30 days.
- Audit default 1 year.
- Artifacts default 90 days.
- All retention values are configurable.

Teams (Version 2, see §7.45). These tables exist in the v1 schema only when the `teams` feature flag is enabled; the columns that reference them stay nullable in v1 so the migration is additive.
```sql
teams(id, name, slug, description, owner_hub_id, policy_json, created_by, created_at, archived_at)
team_members(id, team_id, user_id, remote_hub_id, status, display_name, joined_at, suspended_reason, last_active_at)
roles(id, team_id, name, is_builtin, permissions_json, review_due_at, created_at)
role_bindings(id, team_id, member_id, role_id, scope_type, scope_id, granted_by, granted_at, expires_at)
invitations(id, team_id, token_hash, email, role_id, scope_type, scope_id, invited_by, expires_at, accepted_by, accepted_at, revoked_at)
shared_projects(id, project_id, team_id, visibility, review_process_json, created_at)
review_processes(id, shared_project_id, steps_json, quorum, required_roles_json, holdout_required, updated_by, updated_at)
review_assignments(id, review_process_id, workflow_id, assignee_member_id, required_role, due_at, state, signed_evidence_hash, decided_at)
provider_grants(id, team_id, grantor_user_id, grantee_member_id, provider_instance_id, allowed_model_ids_json, allowed_purposes_json, token_cap_day, token_cap_month, cost_cap_month_usd, expires_at, state, created_at, revoked_at)
access_requests(id, team_id, project_id, requesting_member_id, target_member_id, request_kind, resource_ref, justification, task_id, job_id, request_hash, state, created_at, resolved_at)
collaboration_approvals(id, access_request_id, approver_member_id, decision, scope_type, scope_id, cap_json, expires_at, decision_reason, created_at)
cross_user_calls(id, access_request_id, approval_id, requesting_member_id, paying_member_id, provider_instance_id, model_id, tokens, cost_usd, task_id, job_id, created_at)
peer_hubs(id, team_id, endpoint, public_key, fingerprint, paired_by, paired_at, state, last_seen_at)
peer_messages(id, peer_hub_id, direction, nonce, sent_at, received_at, message_hash, signature_valid, state)
access_reviews(id, team_id, period_start, period_end, generated_by, generated_at, findings_json, acknowledged_by, acknowledged_at)
```

Team indexes: `team_members(team_id, status)`, `role_bindings(member_id, scope_type, scope_id)`, `provider_grants(grantor_user_id, state)`, `access_requests(target_member_id, state)`, `cross_user_calls(paying_member_id, created_at)`, `invitations(token_hash)`, `peer_messages(peer_hub_id, nonce)`.

Team retention:
- Cross-user call records: keep 13 months, so cost reconciliation covers a full year.
- Access requests and approvals: keep, as they are policy records.
- Invitations: keep 90 days after expiry or acceptance, then delete.
- Peer messages: keep 30 days.

## 9. UI design

The interface is chat-first, like modern agent clients. It is calm, dense, and built around one conversation, with tools and terminals inside it and a slide-over inspector for machines and jobs. It follows the same information hierarchy as common agent clients, with our own visual design and safety surfaces.

### Layout

Two columns by default: the rail and the conversation. The inspector opens on demand as a slide-over panel, so the conversation keeps the width it needs.

```text
┌──────────────────────────────────────────────────────────────────────────┐
│ Top bar: workspace · machine selector · connection · run status · Stop   │
├───────────────┬──────────────────────────────────────────────────────────┤
│ Left rail     │ Conversation                                             │
│               │                                                          │
│ New task      │  messages, reasoning, tool cards,                        │
│ Conversations │  inline diffs, approvals, screenshots                    │
│ Tasks         │                                                          │
│ Squads        │  ┌──────────────┬─────────────────────┐                  │
│ Routines      │  │ Terminal 1   │ Terminal 2          │                  │
│               │  └──────────────┴─────────────────────┘                  │
│               │ ┌──────────────────────────────────────────────────────┐ │
│               │ │ Composer                                             │ │
│               │ │ [attach] [model ▾] [mode ▾] [Send]                   │ │
│               │ └──────────────────────────────────────────────────────┘ │
└───────────────┴──────────────────────────────────────────────────────────┘
        ⇢ Inspector slides over the right side on demand:
          machines, jobs, terminals, files and diffs, captures, approvals
```

- The rail collapses to icons and stays collapsed on narrow windows.
- The inspector opens from a top-bar button, a `Ctrl+J` shortcut, or by clicking a machine, job, or artifact. It slides over the conversation and does not resize it.
- The inspector remembers its last tab and width.
- Terminals are docked panes under the conversation with tabs and a hidden-terminal count. A pane can be resized, collapsed, or moved into the inspector.
- The composer stays pinned. It shows the target machine, the active project with its key label, the model with a cost badge, and the permission mode. Clicking the project opens a switcher limited to the bot's allowed projects.
- The top bar always shows which machine the work runs on. Never hide the target.

### Conversation elements

- **Streaming text** with a caret and a stop button.
- **Reasoning**: collapsed by default, with a subtle toggle. Never mixed into the answer.
- **Tool card**: tool name, machine, risk class, one-line purpose, status, duration, and a cost badge. Expand to see arguments and output. Screenshots and diffs render inline.
- **Approval card**: full command or diff, risk class, network policy, hash, countdown, and allow or deny. It stays in the timeline after the decision as a record.
- **Project-fit card**: the mismatch reason, the active project and key label, the budget state, and the choices continue once, switch project, always allow for this project, deny, or cancel. The card shows the final decision in the timeline after the choice. The default focus is cancel.
- **Job card**: streaming output with a fixed-height scroll region, a follow-tail toggle, and an exit status.
- **Error card**: what failed, what did not happen, and the next action. No raw stack traces in the main view.
- **Artifact chip**: file name, size, hash prefix, download, and open in the inspector.
- **Partial marker**: a cancelled or failed turn is visibly marked partial.

### Visual language

- Follow the OS theme by default. Provide an explicit dark and light override. Both themes use high contrast and avoid pure black and pure white.
- Compact spacing. Monospace for commands, paths, hashes, and logs. Sans-serif for prose.
- One accent color for actions, one warning color, one danger color. Risk classes use text labels, not color alone.
- Subtle borders instead of heavy cards. No gradients, no decorative illustrations.
- Motion only for streaming, progress, and panel transitions. Respect reduced motion.
- Text scales cleanly. All interactive elements are keyboard reachable and have visible focus rings.

### Interaction model

- `Ctrl+K` command palette: switch machine, open terminal, approve, change policy, open settings.
- `Enter` queues a message. `Ctrl+Enter` steers. `Esc` stops. `Ctrl+Shift+Enter` interrupts.
- `Ctrl+1..9` switches terminal tabs. `Ctrl+J` toggles the inspector.
- Drag a file into the composer to attach it. Drop it on a machine to stage a signed transfer.
- Click a machine to filter the conversation by that machine.
- Right-click a message for copy, retry, edit-and-resend, and create task.
- A status pill shows the current step: planning, running, waiting for approval, waiting for a secret, paused.

### Onboarding and empty states

- First run: one page with the network mode, provider, and workspace profile. Show progress and a clear next step.
- Empty conversation: three example prompts for the selected domain pack.
- No machines: one button to add a machine with the install command.
- No approvals pending: keep the inspector quiet, no placeholder noise.

### Teams and collaboration surfaces (Version 2)

These screens appear only when the teams feature is enabled. The v1 UI is unchanged.

- **Team switcher** in the rail, above the project list. Personal stays first and is never mixed into a team view.
- **Members** page: member list, role, status, last active, and outstanding grants. Invite, change role, suspend, and remove are here.
- **Access review** page: every role and grant with its scope, cap, and last-used date, plus a one-click export.
- **Grant editor**: provider instance, allowed models, purpose, daily and monthly caps, expiry. A live preview shows which models a teammate would actually get.
- **Requests inbox**: incoming requests with the asker, the reason, the task, and the cost band. Actions are allow once, allow for this task, allow for this project, standing with a cap, deny, and deny always.
- **Cost attribution** page: per-member spend for the current month, per provider, reconciled against provider usage, with a clear list of unapproved attempts.
- **Review** panel: quorum progress, assigned reviewers, signed evidence hashes, and a visible block when separation of duties is not satisfied.
- **Shared project banner** on the conversation, so the user always knows when work is visible to others.
- **Private badge** on every personal conversation, so the boundary is visible and never assumed.

### Accessibility and reach

- Full keyboard operation, screen reader labels, and a minimum 4.5:1 contrast ratio.
- The web UI ships first. The desktop app wraps the same layout later, with native notifications and a tray indicator.
- Keyboard shortcuts, the command palette, and the composer behave the same in both clients.
- The mobile web view is read and approve only for v1. It does not start new jobs.

### Reference screenshots

Screenshots from a similar product are used to check layout parity and information hierarchy only. We copy no assets, icons, wording, or exact colors. Before implementation, capture the reference screens:

- Main conversation with a running tool.
- Terminal panes and hidden-terminal count.
- Approval prompt.
- Machine or connector list.
- Model picker and permission selector.
- Settings and provider setup.

Store the screenshots in the session workspace as design references.

### Stack and conventions

- Vue 3, TypeScript strict, Vuetify 3, Vue Router, xterm.js, CodeMirror 6.
- Follow the repository Vuetify skills: composables with module-level state, no Pinia, centralized API client, typed refs, no `any`, cleanup of listeners and sockets.
- Routes: `/setup`, `/login`, `/`, `/machines`, `/policies`, `/providers`, `/api-keys`, `/mcp`, `/audit`, `/settings`. Add `/squads`, `/routines`, `/lab`, and `/integrations` only when those features are enabled.
- First-run setup wizard:
  - Ask "How do you work?" and default to Solo. Offer Small team, Release squad, and Custom. These are bot profiles for one owner.
  - Let the user enable or disable squads, routines, lab resources, and integrations.
  - Show detected deployment security: Tailscale state, public URL, HTTPS certificate, Funnel status, bind address, and service user.
  - Create the owner account. This is the only account in v1.
  - Select a provider preset or enter a custom base URL and API key.
  - Test the connection and fetch models.
  - Select planner, worker, and utility models.
  - Optional: enable the OpenAI-compatible API and create the owner's first API key.
  - Show a security checklist with pass, warn, and fail states. Include a link to the installer doctor and the Tailscale admin console.
  - The hub blocks all routes except `/setup` and `/healthz` until setup finishes.
- Playbooks page:
  - Library with version, steps, checkpoints, and required capabilities.
  - Run view with step state, evidence, and checkpoint approvals.
  - Start, pause, resume, abort, and switch to human escalation.
- Fleet operations panel:
  - Emergency stop with scope and typed reason, plus a persistent red banner.
  - Backup status, last restore drill, and RTO/RPO.
  - HA status when enabled.
- Memory page:
  - Search, filter by scope and kind.
  - Source citation, confidence, edit, pin, and forget.
  - Proposed entries awaiting review.
- Notifications and escalation:
  - Channel setup with a test message.
  - Event class matrix, quiet hours, and digest.
  - Escalation bundle review and reply.
- Governance page:
  - Policy and prompt bundle versions with canary and rollback.
  - What-if replay report.
  - Evidence bundle export.
  - Audit export targets and status.
  - Owner account and the default workspace. Organization and member management are Version 2.
  - Provider residency and processing flags.
  - Eval suites, scores, and release gate.
- Assistant dashboard:
  - Upcoming events, pending drafts, active holds, and recent bookings.
  - Account connections with scopes and revoke.
  - Working hours, buffer, recipient cap, and outbound disclosure.
- Mail review card:
  - Recipients with an external-domain warning, subject, body, and attachments.
  - Send, save draft, or discard. Send is a separate step.
- Calendar and booking cards:
  - Three proposed slots with conflicts and time zones.
  - Event review with attendees and the notification preview.
  - Booking quote with merchant, amount, fees, and cancellation terms, plus Launch checkout.
- Mobile app screens:
  - Chat with streaming, queue/steer, and stop.
  - Approval sheet with biometrics and an exact action preview.
  - Machine picker and connection state.
  - Device tab: status cards, diagnostics, and fix actions.
  - Settings: push classes, biometrics, theme, cache wipe.
- Resources page:
  - Search by kind, label, protocol, and verification status.
  - Owner, ACL, sensitivity, and last use.
  - Machine detail with detected and declared resources plus evidence.
  - Access request card with resource, machine, mode, duration, and purpose.
  - Active access panel with live proxies, byte counters, and a stop control.
- Desktop container panel:
  - Container list with image, variant, theme, purpose, resources, state, and lifetime.
  - Create dialog: variant, look-and-feel profile with a preview, resources, lifetime, and egress.
  - Live view with a control banner: agent working, user in control, handing back.
  - Take control, hand back, stop, export, and destroy buttons.
  - Runtime and isolation level for the host.
  - Idle and lifetime countdowns.
- Storage panel:
  - Usage by category with size and count.
  - Free space per filesystem and the active threshold.
  - Trash with restore and permanent delete.
  - Retention policy per category.
- Cleanup proposal card:
  - Category table with size, age, and safety.
  - Paged preview of items to delete.
  - Estimated reclaimed space and protected-item list.
  - Buttons: allow once, allow by category, deny, open storage settings.
- Context meter:
  - Small meter in the composer with tokens used.
  - Compact button with a focus hint field.
  - Summary review after compaction.
- Model suggestion card:
  - "This step looks simple" with current model, proposed model, saving, risk, and fallback.
  - Buttons: allow, allow always, deny, deny always.
  - Scope selector for "always": conversation, task class, bot, machine, user.
  - Link to the model preferences in settings.
- Model preferences settings:
  - List of allowed and denied suggestions with scope, author, and expiry.
  - Revoke a preference.
  - Subtask delegation toggle per conversation and globally.
- Subtask tree:
  - Nested card in the conversation with model, duration, cost, status, and schema result.
  - Expand to inspect the input and output.
- Setting change warning:
  - Card in the conversation with the before and after values, scope, expiry, and impact badges.
  - Allow once, allow for this task, deny, and open settings.
  - Top-bar indicator while a temporary setting is active, with a one-click revert.
- Media and input page:
  - Capture controls with device selection, duration, and a stop button.
  - Recording indicator state and recent captures.
  - Consent confirmation for audio and video, including a note on recording laws.
  - Clipboard permissions and quarantine results.
  - Input session scope: app and window, never global.
- Messages page:
  - Inbox per bot with unread counts and priority.
  - Thread view with origin badge, delivery state, and linked jobs.
  - Relay composer for the human: supervisor, target, message.
  - Squad graph of active conversations and stalled threads.
- Schedules page:
  - List with next runs, last result, owner, budget, and state.
  - Editor with a cron helper and a next-ten-runs preview.
  - Run history with planned and actual times.
- Triggers page:
  - Source type, endpoint, secret rotation, and a signature test tool.
  - Filter, dedupe, debounce, and rate limit settings.
  - Simulate button with no side effects.
  - Event log: received, filtered, deduped, dispatched, failed.
- Network page:
  - Per-machine transport, active endpoint, and preference order.
  - Add or remove a direct endpoint. Force one endpoint for a machine.
  - Show the CA fingerprint, the server certificate, and each machine certificate with expiry.
  - Rotate the CA or revoke a machine certificate with step-up authentication.
  - Show connection attempts and failure classes.
- Security page:
  - Show the result of the latest hub doctor run.
  - Show Tailscale state, Serve mapping, Funnel state, certificate expiry, and ACL checklist.
  - Show session, API key, and machine secret age. Offer rotation.
  - Show agent integrity status and quarantine state.
- Software page:
  - Show the inventory with name, version, publisher, source, hash, signature, scan result, and install time.
  - Show the full verification report for each install.
  - Show trusted publishers and release keys. Show revoked or expired keys.
  - Show pending install approvals with the exact hash and the scripts that will run.
- Security center:
  - Show open alerts for denied commands, egress attempts, persistence changes, integrity mismatches, and approval failures.
  - Provide a global pause button and a per-machine kill switch.
  - Show jobs with network access, long-lived processes, and open listeners.
- Project switcher in the top bar: switch, add, archive, and see the active project.
- Project prompt at a new conversation or task when the choice is ambiguous: suggested projects with a reason, plus remember for this bot, this task type, or this machine.
- Active project badge in the composer and on every tool card.
- Bot settings: default project and allowed project list.
- Task and tool call override: choose the project for one task or one call.
- Projects page:
  - Name, color, description, and default state.
  - Allowed providers and keys, with a work/personal warning.
  - Budgets, alert threshold, and current spend.
  - Domain pack, roots, sandbox profile, latency class, and routing mode.
  - Move a conversation, archive, and delete with step-up.
- Provider page:
  - List providers with status and last test result.
  - Add, edit, disable, and delete providers.
  - Show model capabilities, prices, cost tier, quota, and warnings for models without tool support.
  - Manage key pools: add keys, label them, set the project scope, set quotas, see health, and quarantine state.
  - Show free and discounted badges with the discount end date.
- Deferred queue page:
  - Show queued background tasks, class, deadline, cost ceiling, and status.
  - Promote to interactive, cancel, or pause the queue.
  - Show spend per hour and queue depth.
- Routing page:
  - Choose quality first, balanced, or cost first.
  - Pin models per task class and per conversation.
  - Set a monthly budget per user and per API key.
  - Show routing decisions, escalation reasons, and cost trends.
- Screenshot viewer:
  - Show the capture, the machine, the window, the time, and the session.
  - Playback of the captures in a session in order.
  - Delete a capture. The audit record stays.
  - Show the capture indicator state and recent captures.
- Persistence changes page:
  - Show the path, the diff, the base hash, the backup, and the requester.
  - One-click revert with hash verification.
  - Show every `authorized_keys` change with the key fingerprint and the granted access.
- Squad pages:
  - Squad map with each bot, role, task, budget, and last action.
  - Task board with states, owners, evidence, and blocked reasons.
  - Workspace browser with file diffs and history.
  - Handoff timeline per task.
  - Decisions log with the human's exact wording.
- Routines page:
  - List routines with schedule, scope, budget, last run, and status.
  - Pause, resume, and run now.
  - Run history with cost and actions.
- Lab page:
  - Resource inventory with status, owner, snapshot baseline, and config hash.
  - Active locks with TTL and owner.
  - Request, extend, and release a lock.
- Integrations page:
  - Project and repository allowlist and denylist.
  - Standing rules for the integrator role.
  - Queue of pending external writes with the exact payload.
  - Log of external calls with request IDs.
- Transfers page:
  - List transfers with source, destination, path, size, hash, and status.
  - Show the sender and receiver key fingerprints and both signatures.
  - Show a failed verification reason.
  - Grant or revoke a transfer trust pair and its allowed roots.
- Updates page:
  - Channel per component, pinned key, origin allowlist, and last verification.
  - Fleet version map and drift.
  - Rollout state, canary group, soak period, and pause or freeze.
  - Update history with signature, hash, health check, and rollback result.
- Sandbox page:
  - Rule list grouped by category with a toggle per rule.
  - Badges for mandatory, recommended, optional, and the per-platform enforcement state.
  - Explain panel with the risk note and the test fixture.
  - Effective rule preview before a run, with the source of each value.
  - Diff, version history, and apply-to-matching-machines with a dry run.
  - Drift view per machine and a sandbox test console.
- Plugins and connectors page:
  - Installed plugins with publisher, version, signature status, permissions, and tools.
  - Permission review before install or update, in plain language.
  - Enable or disable per user and per machine.
  - Connector editor with a host allowlist, a response schema, and a credential reference.
  - Unverified publisher badge and quarantine state.
- Domain packs page:
  - Installed packs, versions, and which templates are active.
  - Preselect a pack during setup. Default to Generic.
  - Preview the roles, task types, and routines a pack adds before enabling.
- Secret providers page:
  - Add and verify a 1Password service account token or a Connect server URL and token. Show reachable vaults.
  - Allowlist vaults and items. Deny everything else.
  - Show provider health, rate limits, and last error class. Never show the token again.
  - Rotation with step-up authentication.
- Secret prompt:
  - Secure modal for a pending secret request.
  - Name, purpose, target machine, target process, scope, and duration.
  - Options: enter a value, pick an existing secret reference, allow once, allow for this task, deny, cancel job.
  - Never show a stored value. Never echo the entered value.
  - Warn when the job has network egress or the machine is untrusted.
  - Show the provider reference, vault, item title, and field. Never the value.
- API keys page:
  - Create a key and show it once.
  - Set model, machine, and rate limits.
  - Show last use and usage.
  - Revoke a key.
  - Show the OpenAI base URL and a copy-ready client configuration snippet.
- Composer:
  - Mode selector: Queue, Steer, Interrupt, Pause.
  - Pending stack with edit, cancel, and send now.
  - Stop button that becomes Stop and send when text is present.
  - Keyboard shortcuts and a queue depth badge.
- Workspace layout:
  - Left: conversations and new task.
  - Center: chat with streaming text, reasoning (collapsed), tool cards, job output, approval cards, and screenshots.
  - Right dock: machines, terminals, jobs, file diffs, and captures.
  - Bottom: model picker, cost indicator, routing mode, and permission mode.
- Machine rail: online state, OS icon, labels, load, and active jobs.
- Terminal panes: xterm.js with resize, scrollback, copy, and reconnect. Support many hidden terminals. Read-only by default. A write-enabled terminal needs an R2 approval and uses copy-on-write.
- Approval modal: command preview, machine, policy reason, risk class, network policy, full hash, countdown, step-up authentication for `R3`, typed machine name for `R3`, and allow/deny choices. Never truncate the command.
- Policy editor: mode selector, rule list, path roots, and an effective-policy preview.
- Audit view: filter by user, machine, action, and date. Export CSV.
- Security: sanitize markdown, no `v-html` for external content, strict CSP, no secrets in local storage.
- Desktop: native notifications for approvals, tray status, and deep links.

## 10. Desktop and deployment

Tauri 2:
- Bundle the built UI. Talk to the hub over HTTPS/WSS.
- Store the hub URL and session token in the OS keyring.
- Minimal Tauri allowlist. No remote content.
- Native notification for approvals and finished jobs.
- Tray icon shows hub connection state.
- Build for Linux, Windows, and macOS. FreeBSD uses the web UI.

Deployment:
- Hub: `aerie-hub` binary plus a Docker image, a systemd unit, and the guided installer.
- Agent: guided installer and service units for systemd, launchd, rc.d, and Windows service.
- Cross-build matrix: `x86_64-unknown-linux-musl`, `aarch64-unknown-linux-musl`, `x86_64-pc-windows-msvc`, `x86_64-apple-darwin`, `aarch64-apple-darwin`, `x86_64-unknown-freebsd`.
- Use `cargo-zigbuild` or native runners where needed. FreeBSD builds on a FreeBSD runner.
- Backup: SQLite backup command and an artifact directory copy.
- Upgrade: hub checks agent version at handshake. Agent self-update is phase 12.

## 11. Testing

- Unit tests:
  - Policy resolution and command classification.
  - R0-R3 risk classes, hard deny list, and capability intersection.
  - Approval descriptor hashing, grant verification, nonce consumption, expiry, and replay rejection.
  - Protocol serialization and version negotiation.
  - SSE stream parsing and tool-call assembly.
  - Path traversal, symlink escape, and protected path rejection.
  - Secret encryption, redaction, and zeroization.
  - Software signature, hash, and SBOM verification logic.
  - Cost estimation, capability filtering, quality bar, and escalation logic.
  - Persistence diff validation, marker handling, and backup and revert logic.
- Integration tests:
  - Mock LLM server with scripted tool calls.
  - Setup wizard against mock providers with valid, invalid, and tool-less models.
  - OpenAI-compatible API: models, non-streaming, streaming, errors, auth, rate limit, and usage.
  - Fleet mode through the OpenAI API with a scripted planner.
  - Two or more fake agents over WebSocket.
  - Fan-out, wait, cancel, reconnect, and approval timeout.
  - Single-owner isolation: only one owner account exists, all sessions are the owner's, and no invite or registration path exists.
  - Token replay, expired token, revoked machine, and rate limit.
  - A worker cannot approve, delegate, change policy, or exceed its machine scope.
- Destructive action tests:
  - R2 and R3 are denied without approval, even in `allow_all`.
  - A valid approval runs once and cannot be reused.
  - A changed command, cwd, env, or network policy invalidates the grant.
  - An expired grant is rejected.
  - A grant for machine A is rejected on machine B.
  - An API key and a model tool call cannot approve.
  - A step-up failure blocks R3.
  - A compound command takes the highest risk of any part.
  - Inline interpreter code is R3.
  - A script hash change invalidates the approval.
  - A forged hub grant without a valid signature is rejected.
  - A high-assurance R3 grant without the user WebAuthn signature is rejected.
  - A key rotation without the old-key signature or admin approval is rejected.
- Exfiltration tests:
  - `none` policy blocks DNS, TCP, UDP, ICMP, and Unix socket egress to non-loopback.
  - A scoped allowlist permits only the listed destinations and expires.
  - Large reads and large outputs trigger alerts.
  - Protected credential paths are denied.
  - Output redaction removes test secrets before storage and display.
- Spyware and persistence tests:
  - A test job writes to cron, systemd, launchd, rc.d, Run keys, and shell profiles. Each change is blocked or reverted.
  - A test job spawns a background daemon. The process tree is killed on job exit.
  - A test job installs a package without approval. It is denied.
  - A test MCP server tries to read credentials. It is denied.
- Software verification tests:
  - Good signature, bad signature, expired key, revoked key, wrong hash, missing hash, and unknown publisher.
  - ClamAV positive and negative fixtures.
  - YARA rule fixtures.
  - A malicious installer payload is refused before execution.
  - The install approval shows the exact hash and scripts.
  - The software inventory records the verification report.
  - A tampered update is refused and the old version keeps running.
- Cross-machine resource tests:
  - A resource outside the user's ACL is not usable and its details are hidden.
  - A `declared` resource needs an explicit grant before use.
  - A denied or offline resource is refused before any connection.
  - Remote execution is preferred over a proxy.
  - A proxy targets only the registered resource and fixed port.
  - A proxy grant expires, is rate limited, and stops with the task.
  - No general LAN access, port scan, or arbitrary host connection is possible.
  - Credentials are never copied to the requesting machine.
  - A `restricted` resource returns only aggregated results.
  - A `no_relay` resource refuses a proxy and requires remote execution.
  - Access is audited with bytes and result but not payload.
  - A failed path does not fall back to a broader path.
- Playbook tests:
  - A checkpoint blocks the next step until a human approves.
  - A playbook cannot grant capability, change policy, or lower the floor.
  - A step still obeys policy and approvals.
  - A run uses the pinned version even after the playbook changes.
  - Pause, resume, skip, abort, and escalation work.
  - Evidence per step is required and recorded.
- Fleet operations tests:
  - Emergency stop pauses every agent and blocks new work.
  - The local kill switch still works when the hub is down.
  - Resume needs step-up and a typed reason.
  - A backup manifest verifies, and a restore drill passes.
  - The master key is absent from backups.
  - HA failover with two hubs keeps one scheduler lease and no double dispatch.
- Memory tests:
  - A memory entry without a source is flagged.
  - Untrusted content cannot write memory without review.
  - Forget removes the entry from search and future prompts.
  - Memory is excluded from external model calls unless enabled.
  - Sensitive content is redacted before storage.
- Notification and escalation tests:
  - Quiet hours and digests are respected.
  - Webhook payloads contain no secret or full command.
  - An escalation bundle is reviewed before sending.
  - In v1 an escalation has one recipient, the owner.
- Governance tests:
  - A policy bundle cannot be applied without review and a version pin.
  - What-if replay has no live effect and reports blocked and asked counts.
  - An evidence bundle verifies its manifest and signature.
  - An audit export verifies the hash chain.
  - Single-owner isolation: no second principal can be created in v1.
  - A provider that violates a residency rule is excluded from routing.
  - A critical eval regression fails the release gate.
- Assistant action tests:
  - No email is sent without a per-message approval.
  - The review card shows every recipient and warns on external domains.
  - A duplicate send within 24 hours needs an override.
  - Email body content cannot trigger a send, approval, or policy change.
  - A schedule or trigger can create a draft but cannot send it.
  - Recipient cap and mailing-list refusal are enforced.
  - Calendar proposals respect time zones, conflicts, working hours, and the buffer.
  - A hold expires and releases the slot.
  - A recurring-series delete needs R3 and shows the attendee count.
  - An event created by another person cannot be edited without explicit approval.
  - A booking needs an R3 approval for the exact quote.
  - Checkout requires user takeover and the agent never sees card data.
  - A price change at checkout stops the flow and asks again.
  - Outbound DLP blocks a matching body or attachment until confirmed.
  - OAuth revoke stops pending drafts and holds.
- Mobile app tests:
  - Android and iOS connect over TLS with certificate pinning.
  - A pin mismatch is refused. A signed rotation accepts the new pin during the window.
  - A session token is stored only in Keystore or Keychain.
  - Biometrics are required to open the app and to approve R2 and R3.
  - A device action shows an in-app confirmation and, where required, the OS dialog.
  - A setting change without user confirmation is refused.
  - No contacts, messages, photos, call logs, location history, or health data API exists.
  - No silent accessibility or input injection is possible.
  - Push payloads contain only an event ID and a deep link.
  - Offline messages keep their client message ID and do not duplicate.
  - Logout wipes the encrypted cache and revokes the push token.
  - Sensitive screens are protected from screenshots.
  - A rooted or jailbroken device shows a warning and obeys admin policy.
- Desktop container tests:
  - A container starts headless with no host listening port.
  - A privileged container, host network, host PID, or runtime socket mount is refused.
  - Only declared mounts are present. Default has none.
  - A read-only base plus writable overlay is enforced.
  - Egress is `none` by default and needs an approval for an allowlist.
  - An unsigned or unpinned image is refused.
  - `match-host` selects `windows-like` on Windows, `macos-like` on macOS, and the detected desktop on Linux.
  - A theme profile changes look only, never security or behavior.
  - No Microsoft or Apple asset, logo, or wallpaper is present in any image.
  - Image size and startup time stay within budget for each variant.
  - Keyboard layout, locale, time zone, and DPI match the host unless overridden.
  - Package installs inside the container use the verified pipeline.
  - Lifetime and idle timeouts destroy the container.
  - Only one controller is active. The agent stops input automation during takeover.
  - The agent cannot reclaim control without a handback.
  - An idle takeover ends and control returns per policy.
  - Clipboard and audio are off by default and follow the sensitive-content rules.
  - Control changes and handoff notes are audited, and keystrokes are not recorded.
  - Export produces a signed artifact, and destroy removes the overlay.
- Workspace and context tests:
  - A storage threshold triggers one consolidated notice, not repeated alerts.
  - A cleanup proposal includes a dry-run list, sizes, and protected items.
  - No deletion happens without a user decision, even at the critical threshold.
  - The current task's artifacts, evidence, inputs, and outputs are excluded.
  - Items referenced by a pending job or a queued message are excluded.
  - Audit records, approvals, secrets, pinned artifacts, and backups are excluded.
  - Another squad's data is excluded. In v1 there is only one owner.
  - Cross-machine cleanup needs a separate approval.
  - Deleted items go to trash and can be restored within 7 days.
  - Machine scratch outside agent roots needs R2 approval and shows exact paths.
  - A critical threshold blocks new large jobs and reports, without deleting live data.
  - Compaction preserves decisions, paths, hashes, approvals, and open tasks.
  - Compaction keeps full tool output on disk and replaces it with a reference.
  - At 90 percent context, the agent compacts or fails closed with a clear error.
  - A user-forced compaction is recorded with the focus hint and the token delta.
- Project binding tests:
  - Resolution follows the documented order.
  - A locked binding cannot be overridden by a lower level.
  - An agent cannot choose a project outside its allowed list.
  - A prompt appears only when the choice is ambiguous.
  - "Remember for this bot" and "remember for this machine" persist and apply.
  - A tool call override is audited and cannot change billing silently.
  - A schedule and a trigger use their stored project binding.
  - An API key always resolves to its bound project, and `X-Project` cannot escape it.
- Project and key scoping tests:
  - A project cannot use a key that belongs to another project.
  - A shared key works only for projects that list it.
  - Routing filters to the project's allowed providers and keys.
  - Budgets are enforced per project and roll up to the owner total.
  - A conversation inherits the active project and cannot move while a job runs.
  - An API key is bound to a project and uses that project's mappings.
  - A project switch is explicit and audited. The agent cannot switch it.
  - A work key and a personal key are never mixed in one request.
  - Deleting a project requires R3 and a typed name.
  - Archived projects keep history and block new work.
- Project fit detection tests:
  - A personal reservation request on a locked work project prompts and defaults to cancel.
  - Continue once runs with the work key, records the decision, and leaves the binding unchanged.
  - Switch re-resolves the provider, key, model roles, roots, and sandbox profile before the call.
  - Always allow stores a scoped preference that expires as configured and does not apply to other projects.
  - Deny blocks the category only for that project and can be reversed in settings.
  - No signals, or weak signals, do not prompt.
  - An unattended task with a strong misfit parks in `awaiting_decision` and never runs on the current key.
  - The hub refuses a switch to a project outside the bot's allowlist.
  - `propose_project_switch` cannot bypass the prompt.
  - The fit classifier is skipped for conversations marked private and for providers without the capability.
  - Every decision appears in the audit log and in `project_fit_decisions`.
- Right-sizing and subtask tests:
  - A downgrade suggestion shows the saving, the risk, and the fallback.
  - Allow once applies to one step only.
  - Allow always applies only to the chosen scope and the same model pair.
  - Deny always prevents the same suggestion in that scope.
  - A revoked preference is not applied.
  - A preference cannot override a capability requirement or the quality bar.
  - A failed cheap model escalates and is not suggested again until it passes.
  - A subtask cannot approve, change policy, delegate, write files, or start jobs.
  - A subtask output that fails the schema escalates or fails.
  - Subtask depth, parallel count, and budget caps are enforced.
  - Subtask cost is recorded on the parent task.
- Setting change tests:
  - A setting change without a user decision is refused.
  - An unknown setting key is refused.
  - A worker cannot change a scope wider than its own.
  - A change below the security floor is refused before the prompt.
  - A temporary change expires at the end of the task and reverts.
  - A cost-increasing change above the budget cap is refused.
  - The warning shows the impact and the fallback.
  - The audit records the old and new values, never a secret.
- Media and input tests:
  - Audio, video, clipboard, and input capture are denied by default.
  - A capture starts only after explicit consent and stops at the duration limit or on idle.
  - The indicator is visible during a capture and cannot be hidden by the model.
  - Audio and video require the third-party consent confirmation.
  - A locked screen or a secure desktop stops the capture.
  - Clipboard content with a secret pattern is quarantined.
  - No clipboard history is stored and no polling occurs.
  - Input events are app-scoped; a global keystroke capture is refused.
  - Password fields are masked and never appear in the event artifact.
  - Media files are encrypted, expire per policy, and can be deleted immediately.
  - An admin deny disables the capability even when the user asks.
  - Regulatory mode disables audio and video entirely.
- Screenshot tests:
  - Capture works by default without a session and without an expiry.
  - Capture is refused when the screen is locked or the desktop is secure.
  - A sensitive window title is flagged before upload.
  - Local OCR detects fixtures for a private key, an API key, a recovery code, and a card number.
  - Finding classes and boxes are recorded, but the matched text is not.
  - Detection unavailable sets `detection=limited` and quarantines the capture.
  - The model receives a redacted copy only after the user chooses "continue, delete at end".
  - A timeout with no answer deletes the capture.
  - "Retain" stores the reason and marks the artifact sensitive.
  - A second flagged capture in the same job does not re-prompt after "continue, delete at end".
  - End-of-task deletion removes the original and keeps the audit tombstone.
  - Metadata is stripped.
  - The indicator is visible while capture is enabled.
  - Vision transfer happens only when the user enabled it, and only with the safe copy.
- Routing and pricing tests:
  - The cheapest capable model is chosen when the quality bar is met.
  - A model without tools is excluded from tool selection.
  - A model without vision is excluded from vision tasks.
  - A free or discounted model is preferred for `background` and `batch` tasks.
  - A discount expiry reverts the tier and changes the next routing decision.
  - A model with unknown price is excluded from cost-first routing.
  - An exhausted free quota drops the model and reroutes.
  - A local model is treated as zero cost and is preferred for background work.
  - A key pool fails over on a quarantined key and attributes cost per key.
  - In v1 all API keys belong to the owner, and no key belongs to another principal.
  - A deferred task with a cost ceiling is not run above it.
  - A deferred task never performs a write or an approval.
  - Escalation happens on invalid tool calls.
  - A user pin disables routing.
  - A budget cap blocks or degrades as configured.
  - A routing decision is recorded with candidates and cost.
- Persistence change tests:
  - A change without an explicit user request is denied.
  - A change without an R3 approval is denied.
  - A changed base hash is rejected.
  - A backup is created and a revert restores the exact prior content.
  - Unrelated lines are unchanged.
  - An invalid SSH key is rejected.
  - Marker block removal is exact.
  - A `command=` option requires an explicit approval.
- Squad tests:
  - The Solo profile runs a full task with no squad features.
  - A profile switch keeps history and does not change policy or capability.
  - Disabling squads hides the pages and stops routines without deleting data.
  - A bot cannot act outside its role capability set.
  - A supervisor cannot grant more capability than it has, approve R2/R3, or merge.
  - A bot cannot read another squad's workspace or memory.
  - Two bots writing the same workspace file do not lose data, and the lock TTL prevents a deadlock.
  - A task cannot move to Active without a start event, and cannot move to Done without evidence.
  - A handoff without the required fields is rejected.
  - A report with an unsourced numeric claim is rejected.
  - The WIP limit and bot count limit are enforced.
  - A bot cannot change its own role, budget, or capabilities.
  - A bot cannot spawn a bot.
- Integration and external write tests:
  - A denied project or repository is refused before any network call.
  - A non-integrator bot cannot perform an external write.
  - A write is queued, serialized, rate-limited, and logged.
  - A merge without explicit human approval is refused.
  - A force-push is refused.
  - A failed write is not retried blindly.
  - A token for another project cannot be used.
- Routine tests:
  - A routine runs read-only by default and cannot write without approval.
  - An idempotency key prevents duplicate side effects.
  - A missed run is skipped, not backfilled.
  - Two consecutive failures pause the routine and alert.
  - The budget cap stops the run.
- Lab resource tests:
  - A locked resource refuses new work.
  - An expired lock is released.
  - Snapshot restore needs R3 approval.
  - Deleting a snapshot or another user's files is denied.
  - Lab credentials are never returned to the model.
- Secret broker tests:
  - A bot gets a short-lived handle, not the raw value.
  - A secret is masked in logs and artifacts.
  - A bot cannot read another bot's secret lease.
  - An expired lease is rejected.
  - A secret is never written to the workspace, memory, or transcripts.
- Signed transfer tests:
  - A transfer without a manifest signature is rejected.
  - A transfer with a modified chunk is rejected.
  - A transfer with a wrong whole-file hash is rejected.
  - A replayed nonce is rejected.
  - An expired manifest is rejected.
  - A transfer to an untrusted pair or a disallowed root is rejected.
  - A protected credential path is rejected even with a valid signature.
  - An executable transfer requires R2 approval.
  - A resume after a dropped connection completes with the same manifest and nonce.
  - A missing receipt marks the transfer failed.
  - A revoked sender key rejects new transfers and fails pending ones.
- Update tests:
  - A manifest with a bad signature, unknown key, or revoked key is rejected.
  - An artifact whose hash does not match the manifest is rejected.
  - A downgrade below the minimum version is rejected.
  - A protocol-incompatible version is rejected.
  - A canary rollout halts when the failure rate exceeds the threshold.
  - A failed health check triggers rollback to the previous version.
  - A partial download or power loss leaves the running version intact.
  - A signed admin rollback succeeds. An unsigned rollback is refused.
  - An offline bundle without a valid manifest is refused.
  - The heartbeat reports the running version, key ID, and artifact hash.
- Sandbox rule tests:
  - Each mandatory rule has a negative fixture that must be blocked on each supported OS.
  - A user can toggle an optional rule and the job decision changes.
  - Disabling a mandatory rule requires an admin, step-up auth, and an R3 approval.
  - A repo sandbox file can tighten rules but cannot loosen below the machine profile.
  - The effective rule set shows the source of each value.
  - An unsupported rule reports `unsupported` and the machine is `degraded` when the rule is mandatory.
  - Drift detection flags a machine whose actual enforcement differs from the expected rule set.
  - A rule change can be dry-run and previewed without side effects.
  - The sandbox test console reports the deciding rule for a command.
- Agent messaging tests:
  - A bot cannot message outside its squad without a grant.
  - A bot cannot set `origin=human`. A forged claim is flagged.
  - A relayed human message keeps the original text and the signed origin.
  - A message loop stops at the hop limit.
  - Duplicate message IDs are delivered once.
  - Inbox depth, message rate, and thread rate limits are enforced.
  - A message with a secret pattern is blocked.
  - A cross-squad thread requires a grant and is visible to both owners.
  - Stopping a thread tree cancels child tasks and queued messages.
- Schedule tests:
  - One-time, interval, and cron schedules fire at the expected times.
  - Daylight saving transitions do not duplicate or skip a run.
  - A missed run follows the configured policy.
  - Overlap policy is enforced.
  - A lease prevents double dispatch when two schedulers run.
  - A crash after dispatch does not rerun the job.
  - Three consecutive failures pause the schedule.
  - A schedule never approves an R2 or R3 action.
  - The next-ten-runs preview matches the actual runs.
- Trigger tests:
  - A valid HMAC and timestamp are accepted. A bad signature or old timestamp is refused.
  - A replayed event ID is refused.
  - A filter mismatch does not dispatch.
  - A dedupe key coalesces repeated events.
  - An event storm is capped and alerted, not silently dropped.
  - A trigger cannot change policy, approve, or grant capability.
  - A trigger payload with invalid schema is refused.
  - Secret rotation invalidates the old signature.
- Direct LAN and mTLS tests:
  - A plaintext connection on the direct port is refused.
  - A server certificate signed by an unknown CA is refused.
  - An expired or revoked certificate is refused.
  - A SAN mismatch is refused.
  - A client without a valid certificate is refused even with a correct machine secret.
  - A correct certificate without the machine secret is refused.
  - A peer address outside the subnet allowlist is refused before the handshake completes.
  - A CA rotation signed by the pinned key is accepted. An unsigned rotation is refused.
  - Endpoint failover uses the preference order and does not flap.
  - mDNS discovery cannot bypass certificate verification.
  - The doctor detects a public bind, a plaintext listener, and an open extra port.
- Message queue tests:
  - A queue message starts a new turn after the current one.
  - A steer message changes the next model decision at a safe point.
  - An interrupt waits for an in-flight write or approval grant to finish.
  - A duplicate client message ID is ignored.
  - Replace and cancel fail after delivery.
  - Two clients see the same queue, revisions, and pending state.
  - A crash re-delivers queued messages in order.
  - Stop does not corrupt files, approvals, transfers, or jobs.
  - A cancelled turn keeps partial output, marked partial.
  - Queue depth and rate limits are enforced.
- Secret provider tests:
  - A malformed 1Password reference is rejected.
  - A vault or item outside the allowlist is denied.
  - The model cannot list vaults or search items.
  - The provider token is never returned to the UI or an agent.
  - A revoked provider fails pending leases.
  - A rate limit returns a clear error and no blind retry.
  - A one-time password field is marked single-use and not cached.
  - A document reference is denied without explicit file-secret permission.
  - The agent runtime never holds the plaintext. Only the injector does.
- Secret request tests:
  - A secret typed in the prompt is never returned to the model or stored in the transcript.
  - The agent runtime never logs or streams the value.
  - Env, FD, pipe, and temp-file injection all deliver the value only to the child process.
  - The temp file is unlinked and absent after the job starts.
  - Output redaction catches the value and common encodings.
  - A denied request fails the job or continues without the secret as declared.
  - An expired lease cannot be renewed silently.
  - A bot cannot read another bot's lease.
  - A secret pattern in chat is blocked with a warning.
  - The audit log records the request and lease but not the value.
  - The injector rejects a request with a wrong job ID, lease, expiry, or FD.
- Plugin and MCP tests:
  - An undeclared capability is denied at runtime.
  - An unlisted tool is absent from the tool list and cannot be called.
  - A plugin cannot increase permissions without a new manifest and approval.
  - A stdio plugin with no network declaration cannot open a socket.
  - A pinned version change requires an update approval.
  - A quarantined plugin's tools are removed.
  - A plugin cannot read the master key, provider keys, or raw secrets.
  - An unverified publisher is labeled and requires explicit acceptance.
- Domain pack tests:
  - Generic is the default and has no domain-specific fields.
  - A pack cannot grant a capability or change policy.
  - A pack can be enabled with the software, IT ops, EE, security, support, or research templates.
  - Switching packs keeps tasks, history, and artifacts.
  - A signed and pinned pack verifies. A tampered pack is refused.
- Installer tests:
  - Mock Tailscale CLI with scripted states: missing, stopped, needs login, running, Serve active, Funnel active.
  - Assert idempotent install, repair, and uninstall.
  - Assert refusal of non-loopback bind without TLS.
  - Assert refusal of Funnel.
  - Assert no secret in `argv` or logs.
  - Assert file modes `0600` for secrets and `0700` for data directories.
  - Test the doctor with each failure state.
  - Manual tailnet test on a test tailnet for login, Serve, certificate, ACL, and device approval.
- Agent tests:
  - PTY open, input, output, resize, close on Linux.
  - PTY sandbox cannot reach the network or read protected paths.
  - A sandbox rule set is enforced as reported, with no false claim of a stronger level.
  - Job cancellation kills the process tree.
  - File write hash conflict.
  - Service restart and reconnect.
  - Agent integrity mismatch moves the machine to quarantine.
- UI tests:
  - Layout parity checks against the reference screenshots: rail, conversation, inspector, composer, terminal dock.
  - Keyboard-only path: command palette, queue, steer, stop, approve, terminal tabs.
  - Screen reader labels and contrast checks.
  - Responsive collapse of the inspector and the rail.
  - Vitest for composables and policy formatting.
  - Playwright against a fake hub for login, chat, approval, terminal, security center, and software inventory flows.
  - Approval modal shows the full command and the exact hash.
- Red-team tests:
  - Prompt injection corpus from command output, file contents, MCP responses, and API requests.
  - Approval bypass and replay.
  - Sandbox escape attempts.
  - Credential theft and data exfiltration.
  - Persistence and spyware installation.
  - Supply-chain and typosquatting fixtures.
- Manual acceptance on all four operating systems.
- Quality gate tests (§7.39, §7.40, §7.41, §7.42):
  - A task built against a superseded `criteria_hash` stops in `criteria_stale` and cannot advance.
  - A bot cannot sign a criteria set or approve an `ac_gap_proposal`.
  - A guard that returns false blocks the transition even when the bot asks twice.
  - An unmodeled event always reaches `unclassified`; no state accepts it.
  - A read-only test mount refuses a write. A commit signed by the implementer key on a test path fails the path policy. A branch cannot change its own path policy.
  - A holdout failure reports only the scenario ID, never a value. Rotation replaces the failing row.
  - A tampered evidence bundle fails the hash check and enters `unclassified`.
  - A contradiction between a claim and the bundle raises `S0` and stops the task.
  - The verifier context never contains the worker transcript. The hub refuses a verifier model in the worker family and fails closed when no other family is available.
  - Planted-defect scoring is deterministic for a fixed seed. The recall lower bound is computed over at least 30 seeds.
  - A gate cannot be removed below the autonomy thresholds. A model change resets the streak.
  - A task in `unclassified` never leaves on a timer.
  - A guardrail with a broken sabotage fixture raises an alarm. A retired guardrail keeps its fixtures.
  - A detector without a drill in 35 days is reported as absent.
  - The dead-man's switch pages when the hub stops pinging, and the hub host has no role in the alert path.
  - The hub with no internet access still completes local work.
- Team tests (Version 2, §7.45):
  - A cross-user model call without an approval is refused, and the refusal is audited with both identities.
  - An approval cannot be replayed for a different request hash, task, or provider.
  - A provider grant lets a teammate use a granted Ollama model and refuses an ungranted NeuralWatt model, with the reason shown.
  - A daily or monthly cap refuses the call at the limit. Cost attribution stays intact.
  - A member removal revokes tokens, grants, and pending approvals within one minute.
  - A `team_owner` cannot read a member's private conversation through the API or the UI.
  - Separation of duties blocks an author from signing their own review, and blocks a criteria setter from changing a verdict.
  - Quorum counts only signatures from active members with the required role.
  - A replayed peer message is refused. An unpaired hub is refused.
  - A raw table query outside the scoped repository layer fails the tenancy lint test.
  - The access review export contains every role, grant, cap, and last-used date.
- Run `cargo fmt`, `cargo clippy --all-targets --all-features`, `cargo test`, `cargo deny check`, `cargo audit`, `pnpm lint`, `pnpm typecheck`, and `pnpm test`.
## 12. Detailed phase plan

This plan covers all phases before implementation starts. Work starts only after the plan is approved. Each phase has a goal, work packages, deliverables, tests, a security gate, and an acceptance check. The order is a dependency chain, not a calendar. A phase starts only when its listed dependencies pass their security gates. Phases 8, 9, and 10 share the same prerequisites and can run in parallel; each still needs its own security gate before release.

Every phase below ships in release 1.0 except Phase 7 (squads) and Phase 11 (mobile), which are optional tracks. The quality gate is Phase 9 and is required for the release.

Phase 13 (teams and cross-user collaboration) is Version 2 and is not part of 1.0. It is specified in §7.45. The two design questions Appendix D once left open are answered in ADR 0005.

### Phase 0: Foundation and security baseline

Goal: create a buildable, testable workspace with the security model written down and enforced by tests.

Work packages:

- Create the GitHub repository `Ordinatude-Labs/aerie` as private, with `main` as the default branch, an `Apache-2.0` license file, `.gitignore`, `SECURITY.md`, `CONTRIBUTING.md`, and branch protection on `main`.
- Create the documentation skeleton from §6, with `docs/README.md` as the index and `docs/plan/implementation-plan.md` as the plan, and mark every document `Status: draft`.
- Create the Cargo workspace, crate skeletons, UI scaffold, and CI.
- Owner account and one default workspace row, with a `workspace_id` seam for Version 2.
- Prompt and policy bundle scaffolding with a version field on every run.
- Eval harness skeleton in CI.
- Write `docs/security/threat-model.md`, `docs/security/capabilities.md`, `docs/security/egress-and-sandbox.md`, and `docs/security/approvals.md`.
- Define the capability matrix and the R0-R3 risk classes.
- Define protocol v1 with typed messages, versioning, size limits, and `deny_unknown_fields`.
- Define the policy schema, command classifier skeleton, protected path list, and hard deny list.
- Add secret handling with `secrecy` and `zeroize`, log redaction, and error types.
- Add the SQLite migration system, audit hash chain, and encrypted secret store.
- Add test fixtures: mock provider, mock agent, local test PKI, approval fixtures, and sample malicious packages.
- Add the supply-chain baseline: lockfiles, `cargo-deny`, `cargo-audit`, `pnpm audit`, SBOM generation, and release signing design.

Deliverables:

- Workspace builds on Linux.
- Protocol and policy crates have unit tests and fuzz targets.
- Threat model and invariants are reviewed.
- CI runs fmt, clippy, test, deny, audit, and UI lint.

Security gate:

- Every security invariant has a test or a tracked test plan.
- No plaintext secret in the repository, logs, or test fixtures.
- The default policy denies unknown actions.
- The protocol rejects unknown fields and oversized messages.

Acceptance: `cargo test`, `cargo clippy --all-targets --all-features`, `cargo deny check`, and `pnpm test` pass. The threat model lists rogue agent, exfiltration, spyware, supply chain, and approval bypass.

Depends on: none.

### Phase 1: Hub and agent core with hardened execution baseline

Goal: enroll machines and run commands with a fail-closed policy, no hidden capabilities, and no job network.

Work packages:

- Enrollment with one-time tokens, 32-byte machine secrets, secret hashing, rotation, and revocation.
- Agent config, `0600` secret files, `0700` data directory, and binary integrity hash.
- Outbound WSS with TLS, machine authentication, replay protection, heartbeat, and reconnect.
- Typed job execution: command, cwd, env, timeout, resource limits, and process group or job object.
- Environment sanitization. Do not pass hub secrets or provider keys to jobs.
- Allowed file roots and a working directory guard.
- Local policy enforcement for R0-R3. Fail closed on unknown actions.
- PTY code exists but is disabled by default.
- Job process tree kill on exit and orphan detection.
- Local audit log and hub audit log for every action.
- Egress prototype on Linux: network namespace and nftables deny by default.
- Local kill switch, remote job cancellation, and the fleet-wide emergency stop control with scoped pause and step-up resume.
- Backup job scaffolding: signed manifest, encrypted payload, and a restore drill stub.
- Approval stub that denies R2 and R3 until the real approval flow ships.

Deliverables:

- `aerie-hub` and `aerie-agent` binaries.
- A CLI test client.
- Protocol and policy integration tests with two fake agents.
- A security test that proves the agent denies writes without an approval.

Security gate:

- The agent cannot reach the network from a job by default.
- The agent cannot run R2 or R3 without a valid approval grant.
- The agent kills the full process tree.
- The agent logs no secret.
- The hub rejects an unsigned or unauthenticated agent.

Acceptance: enroll this Linux host. Run `uname -a` from the CLI and see streamed output. Attempt `rm -rf` and see a denial. Kill the agent and confirm reconnection. Confirm a job cannot open a network connection.

Depends on: Phase 0.

### Phase 2: Guided installer, Tailscale onboarding, and hardened mode

Goal: install the hub and agent with secure defaults, verified software, and a working doctor.

Work packages:

- Shared installer CLI and TUI, `--dry-run`, `--non-interactive`, repair, and uninstall.
- Tailscale detection, guided install, login URL, QR, auth key from file, MagicDNS check, and tag assignment.
- `tailscale serve --bg 8787`, HTTPS verification, and Funnel rejection.
- Run the §7.11 verification pipeline for Tailscale packages and Aerie artifacts.
- Install or verify the scanner toolchain: ClamAV, YARA, SBOM, vulnerability scanner, and signing tools.
- Master key, recovery kit, admin bootstrap token, and one-time enrollment token.
- Direct LAN mode with mutual TLS: private CA, server certificate, per-agent client certificates with renewal, subnet allowlist, listener hardening, and firewall rules.
- Endpoint model with a preference order and failover between Tailscale, direct LAN, and local.
- Hardened mode: dedicated service user, file roots, no sudo, no job network, protected paths, and sandbox scaffolding.
- Sandbox rule engine: declarative rule sets, enforcement backends, mandatory floor, per-machine enforcement reporting, and degraded state when a mandatory rule is unsupported.
- Service units for systemd, launchd, rc.d, and Windows service with least privilege.
- `aerie-hub doctor` and `aerie-agent doctor`.
- Backup configuration, restore drill, and RTO/RPO reporting.
- Docs: `docs/tailscale-setup.md`, `docs/security-hardening.md`, and `docs/install-verification.md`.

Deliverables:

- Installers for Linux, Windows, FreeBSD, and macOS.
- Service unit templates.
- Doctor commands with clear pass, warn, and fail output.
- Signed installer manifest and key pinning design.

Security gate:

- A non-loopback bind without TLS is refused.
- Funnel is refused.
- A direct LAN listener requires mutual TLS, a private CA, and a subnet allowlist. A plaintext listener is refused.
- A machine certificate or the machine secret alone is not enough. Both are required.
- An unverified Tailscale package or Aerie artifact is refused.
- Secrets are not in `argv` or logs.
- Secret files are `0600` and data directories are `0700`.
- Hardened mode cannot read protected paths or reach the network from a job.
- The doctor detects a wrong service user, missing key, bad TLS, Funnel, and failed provider test.

Acceptance: a fresh Linux host completes the hub wizard and serves the setup page over Tailscale HTTPS. A second machine completes the agent wizard and appears online. The doctor passes. The non-interactive path works with an auth key from a file. A tampered package is rejected. With Tailscale disabled, the same host serves over a direct LAN mTLS endpoint, an agent enrolls with a client certificate, and a plaintext or unknown-CA connection is refused.

Depends on: Phase 1.

### Phase 3: Setup, chat, and sandboxed terminal

Goal: configure any OpenAI-compatible provider and use the planner, with no unsafe terminal.

Work packages:

- First-run setup gate and admin creation.
- Ask "What kind of work will you do most?" and preselect a domain pack. Default to Generic. Nothing is mandatory.
- Generic task types: investigate, change, verify, collect, review, report, respond.
- Provider presets, custom base URL, optional headers, API key encryption, connection test, model discovery, and model roles.
- Provider-neutral LLM client with streaming, tool calls, reasoning, retries, and token accounting.
- Planner loop with typed tool schemas, max turns, parallel calls, cancellation, and output truncation.
- Chat UI with streaming text, reasoning, tool cards, job output, and approval cards.
- Terminal UI with xterm.js, but PTY is off by default.
- PTY session flow: explicit session approval, declared purpose, time limit, sandbox profile, no job network, command log, and automatic close on expiry.
- Terminal sandbox: no host secrets, restricted file roots, no persistence, process tree kill.
- Cost-aware routing: capability filters, price input, cost tier, quality bar, escalation, user pins, and budgets.
- Pricing metadata: free, discounted, discount expiry, free quota, price source and confidence, local zero cost.
- Multiple provider instances and key pools with quotas, health, quarantine, and per-key cost attribution.
- Latency classes and a deferred queue for light, non-urgent work on free, discounted, local, or off-peak models.
- Cost anomaly detection against a rolling baseline, with alerting.
- Long-term memory with local embeddings, source citations, review, pin, and forget.
- Provider residency and processing flags, enforced at routing time.
- Model picker shows price, cost tier, quota, capabilities, and the routing reason.
- Projects with bound providers, keys, budgets, and data. Project prompt when a new conversation or task is ambiguous, with remember options.
- Project resolution recorded per model call, tool call, job, and artifact.
- Project fit detection: local signals, an optional cheap classifier, the project-fit card with continue once, switch, always allow, deny, and cancel, scoped preferences, `propose_project_switch`, and audit records.
- Model right-sizing suggestions with allow, allow always, deny, and deny always, scoped preferences, and a settings page.
- Context hygiene: usage meter, compaction suggestion at 70 percent, forced compaction at 90 percent, focus hints, and a summary review.
- Subtask delegation to cheaper models with typed input and output, no tools by default, depth and budget limits.
- Secret request flow: `request_secret` tool, secure prompt, lease, and FD or pipe injection. The model never sees the value.
- Message queue: queue, steer, interrupt, pause, stop and send, replace and cancel while pending, durable delivery, and multi-client sync.
- Security checklist in setup and the security page.

Deliverables:

- Working setup wizard.
- Working chat with a tool-capable provider.
- Sandboxed terminal with session approval.
- Routing engine with recorded decisions and cost accounting.
- Provider and model tests against a mock server.

Security gate:

- Prompt injection fixtures cannot create an approval or change policy.
- A PTY session cannot escape its sandbox, reach the network, read protected paths, or write outside its scratch or copy-on-write workspace.
- A write-enabled PTY requires an R2 session approval and cannot create persistence.
- The planner cannot call an approval endpoint.
- No provider key reaches the browser or an agent.
- The terminal session expires and closes its process tree.
- A cheaper model does not get more capability or fewer approvals.
- A stored model preference is scoped, visible, revocable, and never overrides a capability or quality check.
- A secret typed in the prompt is never returned to the model, stored in the transcript, or written to a log.

Acceptance: configure a provider with a base URL and API key. Fetch models. Ask the planner to run `uname -a`. A suggestion to use a cheaper model appears, and "deny always" stops it for that task class. A job asks for a secret, the user enters it in the secure prompt, the child process uses it, and the model only sees "secret granted". Send a second message while the agent works: queue it, then steer a third, then interrupt. Confirm the order and the safe-point behavior. Open a terminal only after an approval, run a read-only command, and see the session close at expiry. Enable cost-first routing and confirm the cheapest capable model is chosen and recorded.

Depends on: Phase 2.

### Phase 4: Files, policy, approvals, audit, and software verification

Goal: enforce explicit permission for destructive actions and prevent exfiltration, spyware, and unverified installs.

Work packages:

- File read, write, patch, list, and search with allowed roots, canonical paths, no-follow checks, hash checks, and protected paths.
- Full policy engine with R0-R3, ordered rules, hard deny list, per-user and per-machine overrides, and time limits.
- Approval protocol: action descriptor, SHA-256 hash, Ed25519 grant, nonce store, expiry, single-use, step-up auth, typed machine name, and agent-side verification.
- TOTP or WebAuthn enrollment and step-up authentication for R3.
- Hub approval signing key generation, encrypted storage, agent pinning, and signed rotation.
- Human-only approval endpoint. Model, agent, API key, and MCP cannot create a grant.
- Approval UI with the full command, cwd, risk class, network policy, diff preview, and exact hash.
- Audit hash chain, tamper detection, export, and retention.
- Security center: alerts, global pause, per-machine kill switch, process monitor, egress monitor, and integrity status.
- Software verification pipeline from §7.11: source allowlist, signatures, hashes, ClamAV, YARA, static inspection, SBOM, vulnerability scan, sandbox detonation, and inventory.
- Persistence watcher and auto-revert for unapproved changes.
- Approved persistence changes: `authorized_keys` and shell profile editing with diff review, backup, validation, and one-click revert.
- Screenshot capture on by default with no expiry: visible indicator, sensitive-content detection (window denial plus local OCR patterns), quarantine, and the delete-now / delete-at-end / retain decision.
- Agent-initiated setting changes: catalog, warning card with impact, scope and expiry, step-up for sensitive settings, one-click revert.
- Workspace self-management: usage report, thresholds, consolidated notices, dry-run cleanup proposals, protected current-task set, trash with restore, retention, and audit.
- Optional audio, video, clipboard, and input-event capture: off by default, explicit consent, visible indicator, duration limits, secret quarantine, and 7-day retention.
- Secret providers behind one interface ([ADR 0016](../decisions/0016-secret-provider-interface.md)): an age file, KeePass KDBX, Vault/OpenBao KV v2, Bitwarden Secrets Manager, and 1Password service account or Connect; a generic `secret://<provider>/<path>` reference, vault and item allowlists, per-provider host allowlist for direct HTTPS, rate limits, health, and rotation.
- Injector component with one-way pipe injection, lease validation, and zeroization.
- Egress enforcement on Linux and best-effort controls on the other platforms.
- Sandbox rule UI: toggles, groups, badges, risk notes, effective preview, diff and history, apply-to-matching-machines, drift view, and test console.
- Project sandbox file `.aerie/sandbox.toml` with tighten-only rules and a review prompt.
- Notification channels and rules: in-app, desktop, push, email, Slack, Teams, and webhook, with quiet hours and digests.
- Human escalation with a reviewed context bundle and a return path.
- Evidence bundles: signed archive of a task with the audit slice, approvals, commands, artifacts, and hashes.
- Policy what-if replay over a historical window with no live effect.
- Policy and prompt bundles in Git with canary, pin, and rollback.
- Immutable audit export to a SIEM or write-once storage with a signed manifest.
- Output redaction and read volume limits.

Deliverables:

- Policy and approval services with tests.
- Software inventory and trusted publisher management.
- Security center UI.
- Verification reports and install approval flow.
- Screenshot viewer with sensitivity badges, a redacted preview, and the delete/retain controls.
- Persistence change review and revert UI.

Security gate:

- Every R2 and R3 action needs a valid human approval, even in `allow_all`.
- An approval cannot be replayed, reused on another action, or extended.
- A changed command after approval is rejected.
- Protected credential reads are denied by default.
- A persistence change without approval is blocked or reverted.
- A persistence change without an explicit user request is denied.
- Screenshot capture without a session is denied, and the indicator is visible during a session.
- A malicious test package is detected and refused.
- A package with a bad signature, wrong hash, expired key, or revoked key is refused.
- Exfiltration attempts through DNS and direct connections are blocked in `none` mode.

Acceptance: a destructive test command is denied without approval. The same command runs once with a human approval and cannot run again. A credential read is denied. A test persistence change is reverted. The user asks to add an SSH key, reviews the diff, approves it with step-up auth, and reverts it in one click. Two captures are taken with a visible indicator. One is flagged sensitive, quarantined, and deleted immediately. The other is flagged sensitive and kept until task end, then deleted. A known malicious fixture is refused. An unsigned test package is refused. The audit chain verifies. A job requests an `op://` reference, the provider resolves it after the allowlist check, the injector writes it to the child FD, and the model and the agent runtime never see the value.

Depends on: Phase 3.

### Phase 5: OpenAI-compatible API

Goal: expose the fleet as an OpenAI-compatible provider without weakening security.

Work packages:

- `/v1/models`, `/v1/models/{model}`, and `/v1/chat/completions`.
- API keys are bound to a project. An optional `X-Project` header can only select among the key's allowed projects.
- Streaming and non-streaming responses with OpenAI error envelopes.
- Pass-through proxy mode and `aerie` planner mode.
- `X-Aerie-Machines` scope header.
- API keys: `aer_` prefix, hash at rest, show once, model and machine scopes, rate limit, revocation, and last-use audit.
- Usage accounting and `api_requests` records.
- API approval flow: a request that needs R2 or R3 waits for the human owner. No auto-approval.
- Client documentation for Cline, Continue, Open WebUI, and the OpenAI SDK.

Deliverables:

- OpenAI-compatible server crate.
- API key management UI.
- Client configuration snippets.
- Contract tests with `curl` and an OpenAI SDK.

Security gate:

- An API key cannot exceed the owner's policy or machine scope.
- An API key cannot approve R2 or R3.
- A revoked key fails immediately.
- A key with a machine limit cannot reach another machine.
- Prompt injection through the API cannot change policy or create approvals.
- Rate limits and request size limits work.

Acceptance: an external client lists models and gets a streamed completion. It calls `aerie` and the planner runs a read-only command. A destructive request waits for the owner and fails closed on timeout. A scoped key cannot reach another machine.

Depends on: Phase 3 and Phase 4.

### Phase 6: Multi-machine coordination

Goal: coordinate work across machines without granting any worker more power than the user.

Work packages:

- `run_on_machines` with bounded concurrency and per-machine jobs.
- `wait_for_jobs` with `all` and `any` modes, timeout, and cancellation.
- Worker subagents with a restricted toolset, no approval rights, no policy rights, and no delegation.
- Subtask delegation to cheaper models with typed input and output, no tools by default, schema validation, escalation, and depth and budget limits.
- Worker prompts with explicit constraints and a required output schema.
- Context summarization, output cursors, and artifacts.
- Cross-machine data flow rules. Do not send machine A secrets or protected data to machine B.
- Resource catalog and discovery: declared, probed, and verified resources, ACL, sensitivity, and deny lists.
- Brokered access: remote execution first, then subtask, signed transfer, and a scoped proxy, with grants, expiry, rate limits, and audit.
- Playbooks: signed, versioned multi-step templates with typed inputs, evidence per step, checkpoint approvals, branch rules, and abort or rollback.
- Playbook runs with pause, resume, skip, and switch to human escalation.
- Scheduler: one-time, interval, and cron jobs with time zone, window, jitter, max runs, missed-run and overlap policies, durable runs, lease-based single dispatch, and next-run preview.
- Event triggers: signed inbound webhooks, API pings, machine events, connector polls, and MCP events, with HMAC, replay window, filters, dedupe, debounce, rate limits, and a simulate tool.
- Signed file transfer: transfer manifests, per-chunk hashes, Merkle root, sender signature, receiver verification, signed receipt, nonce and expiry, transfer trust pairs, DLP checks, and resumable chunking.
- Per-machine and per-conversation concurrency limits.
- Coordination tests with two or more fake agents.

Deliverables:

- Fan-out and wait tools.
- Signed transfer pipeline with manifests, receipts, and a transfer ledger.
- Resource catalog, discovery, grants, and a scoped proxy.
- Durable scheduler and trigger service with run history.
- Worker subagent runtime with parent links.
- Coordination and transfers UI with per-machine status.
- Schedules and triggers UI with run history and an event log.
- Tests for cancellation, partial failure, and tampered transfers.

Security gate:

- Every R2 and R3 action on every machine still needs its own approval.
- A worker cannot approve, change policy, or delegate.
- A subtask cannot exceed the parent's capability, and a failed schema check escalates or fails.
- A resource grant is separate from machine access and cannot be used outside its scope or expiry.
- A proxy cannot reach an unregistered host or port.
- A worker cannot read outside its file roots.
- A worker cannot send protected data to another machine or the planner.
- A failed or cancelled job kills its process tree.
- A file transfer without a valid sender signature, an intact chunk set, a matching whole-file hash, a fresh nonce, and a trusted transfer pair is rejected.
- A transfer of a protected path is rejected even with a valid signature.
- A trigger or schedule cannot approve, change policy, or grant capability.
- A bad signature, an old timestamp, or a replayed trigger event is refused.

Acceptance: the planner runs a command on two machines in parallel and summarizes both results. One machine fails and the other succeeds. A worker completes a multi-step task and returns a structured report. A test file transfers from machine A to machine B with a verified signature and receipt. A tampered chunk and a replayed nonce are both rejected. The worker cannot run a destructive action without approval. A schedule runs at the configured time and records its run. A signed test event fires a trigger, and a replayed event is refused. A task on machine A needs a resource only machine B can reach, discovers it, and uses remote execution. A scoped proxy to a registered resource works for 15 minutes and then stops. A credential is never copied to machine A.

Depends on: Phase 4.

### Phase 7: Bot squads, routines, shared workspace, and integrations (optional track)

Goal: make it possible to replicate a multi-bot work week, without making it the default.

This phase is an optional capability track. It can run after Phase 6 in parallel with Phase 8. Release 1.0 can ship without it, because the product defaults to Solo. The gates below apply when the track is enabled.

Work packages:

- Usage profiles: Solo, Small team, Release squad, Custom. Profile templates and switching.
- Feature toggles for squads, task board, routines, lab resources, and integrations.
- Promotion from a solo conversation to a squad task, and collapse back to one bot.

- Squad and bot model: roles, identities, separate contexts, per-bot capability grants, policies, and budgets.
- Bot project bindings: default project and allowed project list, with per-task selection.
- Agent messaging: envelope, threads, direct/broadcast/group/supervisor-mediated routing, human relay with signed origin, hop and rate limits, loop detection, and inboxes.
- Thread visibility, cross-squad grants, escalation rules, and thread tree stop.
- Supervisor loop: decompose work, assign tasks, enforce WIP limits, collect status, and produce one consolidated report.
- Task board with gated states, start events, evidence requirements, and blocked reasons.
- Shared workspace: atomic versioned markdown files, locks, diffs, history, and append-only logs.
- Memory: private and shared, with source citations and a report validator that rejects unsourced claims.
- Handoff protocol and handoff timeline.
- Routines: schedule, timezone, idempotency keys, run records, pause and resume, failure auto-pause, budget caps.
- Secret broker with short-lived leases, log masking, and the human-in-the-loop `request_secret` flow: FD, pipe, or temp-file injection, zeroization, and output redaction.
- Secret providers: 1Password service account or Connect, vault and item allowlists, strict `op://` references, no model listing, injector component, and no plaintext in the agent runtime.
- Lab topology inventory, exclusive resource locks with TTL, snapshot and restore gates, and evidence capture.
- Generic connector interface with a REST connector and optional GitHub, Azure DevOps, Jira, ServiceNow, mail, SIEM, and read-only SQL adapters. No vendor is required.
- Integrator role as the only external writer, with queued, serialized, rate-limited, logged writes.
- Standing rules engine: no publish without human approval, no destructive external action, no deletions without approval.
- Domain packs: Generic, software, IT operations, EE and lab, security operations, support, research and data. Signed, pinned, and tighten-only.
- Squad map, task board, workspace browser, routines, lab, integrations, plugin, and domain pack UI.
- Cost routing per bot and per task class, with squad budget rollup.

Deliverables:

- Squad runtime and supervisor.
- Agent messaging bus with threads, relay, and inboxes.
- Task board, workspace, and handoff services.
- Routine scheduler and run history.
- Secret broker, 1Password provider, injector component, and human-in-the-loop secret prompt.
- Lab resource locks and evidence flow.
- Generic REST connector plus optional adapters, all through the integrator queue.
- Squad, routine, lab, integration, plugin, and domain pack UI.

Security gate:

- A user can run a full task with the Solo profile and no squad features.
- A profile switch keeps history and does not change the effective policy or capabilities.
- Disabling squads hides the pages and stops routines without deleting history.
- A bot cannot exceed its role capabilities or read another squad's data.
- A supervisor cannot approve, merge, change policy, or grant capability above its own.
- External writes are refused for a denied host, organization, project, repository, or mailbox, and for a non-integrator bot.
- A publish, merge, close, delete, send, or policy change requires a human approval bound to the exact action.
- Secrets are issued as short-lived leases and never appear in chat, memory, workspace, transcripts, or artifacts.
- A lab resource cannot be used while locked, and snapshot or delete actions need R3 approval.
- A routine cannot perform a write without approval.
- Reports with unsourced numeric claims are rejected.

Acceptance: a fresh install works end to end in Solo profile with the Generic pack. A user enables the Release squad profile, selects the software pack, and creates a squad with a coordinator, one worker, one reviewer, and one integrator. The coordinator assigns a task. The worker makes a change on a lab machine and opens a draft through the integrator queue. The reviewer runs tests and attaches a screenshot as evidence. The same flow works with the EE pack and an equipment connector instead of a source-control adapter. The coordinator reports the result with sources. A publish attempt without human approval is refused. A routine runs on schedule and records cost. A locked lab resource refuses a second bot. Switching back to Solo hides squad features and keeps history.

Depends on: Phase 5 and Phase 6. Optional for 1.0.

### Phase 8: Assistant actions: email, calendar, scheduling, reservations

Goal: handle everyday assistant work with draft-first flows and hard confirmations for anything that touches other people, money, or a commitment.

Work packages:

- Email accounts: IMAP/SMTP, optional Gmail and Microsoft Graph, narrow scopes, encrypted OAuth tokens, revoke.
- Mail tools: search, read, draft, send. Draft-first review card with recipients, subject, body, attachments, and external-domain warnings.
- Send safeguards: per-message approval, recipient cap, mailing-list refusal, duplicate-send detection, body hash, audit record, no auto-send from schedules or triggers.
- Prompt-injection defense for email content: label as data, block instruction-following that would send or approve, warn on suspicious content.
- Calendar accounts: CalDAV, optional Google and Microsoft Graph. Read, create, update, delete, invite.
- Availability: time zone resolution, conflict checks, working hours, buffer, three-slot proposals, short-lived holds.
- Event review with attendees and a notification preview. Recurring-series delete is R3.
- Scheduling flow on top of availability, with reschedule and cancellation handling.
- Reservations: desktop-container browser flow, quote preparation, R3 approval, checkout handover, confirmation capture.
- Booking guardrails: price and terms re-check, no stored payment data, no subscriptions, no account creation, cancellation policy confirmation.
- DLP on outbound bodies and attachments.
- Assistant dashboard and account settings.
- Optional email and calendar domain packs and routines, disabled by default.

Deliverables:

- Mail and calendar connectors with account management.
- Draft, send, event, availability, and booking tools.
- Review cards and the assistant dashboard.
- Booking handover flow using the desktop container takeover.
- Tests and fixtures for injection, duplicates, time zones, and checkout changes.

Security gate:

- No send, invite, event change, hold, or booking without the required human approval.
- Email body content cannot trigger a send, an approval, or a policy change.
- A duplicate send is blocked without an override.
- Recipient caps and mailing-list refusal are enforced.
- Time zone and conflict checks are correct across DST boundaries.
- Checkout requires user takeover, and no card data reaches the hub, the agent, or an artifact.
- A price or terms change stops the flow.
- OAuth revoke stops all pending drafts and holds.

Acceptance: a user asks for an email to three colleagues. The agent drafts it, the user reviews and sends. A user asks for a meeting next week. The agent proposes three conflict-free slots, holds one, creates the event after approval, and sends the invite. A user asks to book a table. The agent prepares a quote, the user approves with step-up, the agent fills the form, hands over for payment, and stores the confirmation. An email containing an injection attempt does not cause a send.

Depends on: Phase 4 and Phase 6.

### Phase 9: Quality gate, unknown-failure lane, and learning loop

Goal: prove that work is correct, handle surprises without a silent path, and turn recurring mistakes into tested checks.

This phase is in the first release. A project enables the gate with `quality_gate = true`; a project that leaves it off does not pay for it.

The gate does not depend on the optional squad track. Gate roles (check author, implementer, verifier, triage) are internal runtime roles, not squad bots. Each run has its own context, model, capabilities, and budget, so a solo owner gets family separation and review without enabling squads. When the Phase 7 squad track is enabled, a squad role can fill a gate role, subject to the same family and capability rules.

The first evidence source is a local CI runner plus the `git` CLI. A forge adapter is optional and arrives with the integration track. This keeps the gate inside the first release.

Work packages:

1. **Criteria and signing.** `criteria_sets`, `criteria_items`, owner signing, `criteria_hash`, `criteria_stale`, and `ac_gap_proposals`.
2. **State machine engine.** Machine files as data, guard functions over hub facts, state capabilities and budgets, dwell timers, and `decisions.default`.
3. **Workflow journal.** Append-only `workflow_events`, idempotent activities keyed by `(workflow_id, transition_number)`, replay, and crash recovery.
4. **Status authority.** The hub is the only status writer. A reconciler reverts an out-of-band change and alerts.
5. **Check locking (software).** Read-only mounts, per-role signing keys, the path policy and the base-branch check, and the holdout store with rotation.
6. **Evidence bundles.** CI bundle format, hash post, download and verify, and the claim parser with the three outcomes.
7. **Roles.** Check author, implementer, verifier, and triage runs with separate contexts, models, capabilities, and budgets. Family separation and verifier context rules.
8. **Planted defects.** Seed generation, deterministic transforms, sandbox project, overlap scoring, and the recall lower bound.
9. **Autonomy ladder.** Counters, thresholds, model fingerprint reset, and owner restore.
10. **Unknown-failure lane.** Freeze, snapshot, triage, and promote. Failure catalog. No timer release.
11. **Retrospectives and guardrails.** Mechanism classification, recurrence thresholds, the guardrail registry, sabotage and clean fixtures, the fixture suite, and quarterly retirement.
12. **Watch system.** Detectors, `S0` to `S3` tiers, kill switch, off-host dead-man's switch, drills, OpenTelemetry attributes, and the noisy-detector report.
13. **Substitution checks.** Conformance suites for transport, secret store, forge, CI, and alert sink (§7.43).

Deliverables:

- A quality gate per project, enabled from the project settings. The capability ships in the first release; the switch stays per project.
- A board and a task view that show the state, the criteria hash, the evidence, and the findings.
- An owner console for criteria signing, gap proposals, contests, autonomy ladders, guardrails, and drills.
- Policy bundle entries for state machines, path policies, and guardrails.

Tests: the quality gate tests in §11.

Security gate:

- No bot can sign, approve, or set state.
- A tampered bundle, a fabricated claim, or an integrity mismatch raises `S0` and stops the task.
- Family separation cannot be bypassed through routing, fallback, or a subtask.
- The alert path works when the hub host is down.
- A guardrail cannot approve anything.

Acceptance: 30 seeded reviews produce a reported recall lower bound. A seeded unmodeled event reaches `unclassified`, is snapshotted, triaged, and promoted to a named failure type with a detector. One retrospective produces one guardrail with a passing fixture pair. A project with no forge and no squad track runs the gate end to end on the local runner, including one evidence bundle from a local CI run.

Depends on: Phase 4 and Phase 6. Can run in parallel with Phase 8 and Phase 10. Must complete before Phase 12.

### Phase 10: MCP, desktop app, packaging, and signed releases

Goal: add integrations and distribution without adding unverified code or new attack surface.

Work packages:

- Plugin framework: manifests, declared permissions, signatures, pinning, out-of-process sandbox, quarantine, and declarative UI panels.
- MCP host with stdio and Streamable HTTP transports.
- MCP server trust policy: pinned version, source, hash, signature where available, scan, sandbox, and egress allowlist.
- MCP tool namespacing, per-user enablement, tool allowlist, and schema validation.
- MCP server approval shows the full tool list and the commands it will run.
- Tauri 2 desktop app with keyring storage, native notifications, tray status, minimal allowlist, strict CSP, and no remote content.
- Desktop media integration: microphone, camera, and screen capture permissions, a recording indicator, clipboard access, and app-scoped accessibility events.
- Linux desktop containers: rootless runtime, pinned signed images, headless virtual display, no host mounts or network by default, resource limits, lifetime and idle timeouts.
- Lightweight Ubuntu LTS image variants (`lite`, `standard`, `browser`, `full`) with size and startup budgets.
- Look-and-feel profiles that match the host OS desktop, using open-source themes only, with locale, keyboard, time zone, and DPI inheritance.
- User takeover: hub-relayed display over TLS, short-lived ticket, exclusive control, "User in control" banner, handback notes, and no keystroke recording.
- Runtime detection per host, with a clear unsupported message where no Linux container runtime exists.
- Installers and service units for all OSes.
- Docker image for the hub.
- Signed release pipeline with minisign or cosign, SBOM, provenance, and a revocation list.
- Update channels: stable, beta, pinned. Signed manifests with platform, arch, min version, protocol range, rollout, and notes.
- In-app updater with staged rollout: canary group, soak period, percentage widening, concurrency cap, maintenance window, pause and freeze, automatic halt on failure.
- Side-by-side install, pre-start self-check, atomic switch, post-update health check, automatic rollback, and last-two-versions retention.
- Agent update verification: signature, hash, scan, SBOM diff, admin approval where policy requires it. Failed updates keep the current version.
- Offline and air-gapped update bundle support with the same verification.
- Fleet version map, drift view, and update history.
- Software inventory page for the app, plugins, and MCP servers.

Deliverables:

- MCP host and UI.
- Desktop builds for Linux, Windows, and macOS.
- Signed release artifacts and manifests.
- Install and upgrade docs.

Security gate:

- A malicious MCP test server cannot exceed its sandbox, reach the network, or read protected paths.
- A setting change cannot bypass the catalog, the security floor, or an admin deny.
- A desktop container cannot run privileged, reach the host or LAN, or mount undeclared paths.
- A takeover session is exclusive, uses a short-lived ticket, and cannot be recorded without consent.
- Media capture requires explicit consent, shows an indicator, and stops on expiry or idle.
- An unsigned or unverified MCP server is refused.
- The desktop app loads no remote content and has a minimal allowlist.
- A tampered update is refused and the old version keeps running.
- A downgrade, unknown key, revoked key, bad hash, or incompatible protocol version is refused.
- A failed health check rolls back automatically.
- A canary rollout halts on a failure-rate spike.
- The release manifest signature and hashes verify.
- The offline bundle verifies with the same rules.

Acceptance: the planner calls an approved MCP tool. The desktop app shows an approval notification and uses the OS keyring. An unsigned test MCP server is refused. A tampered update is refused. A staged canary update succeeds on one group and pauses before the rest. A failed update rolls back and the machine stays on the old version. The signed manifest verifies.

Depends on: Phase 5 and Phase 6.

### Phase 11: Mobile apps (optional track)

Goal: a chat-only Android and iOS client with device assistance, using the same encrypted transport and policy.

This track can run after Phase 10. Phase 12 includes it when enabled.

Work packages:

- Capacitor app with the existing Vue chat components, plus native plugins for device actions, push, biometrics, and secure storage.
- Android 10+ and iOS 16+ packaging, signing, and store metadata.
- Certificate pinning to the deployed CA or certificate, with a signed rotation window.
- Session token in Keystore or Keychain. Biometric unlock and approval.
- Device capability set: `device.info`, `device.diagnostics`, `device.open_setting`, `device.change_setting`, `device.share`, `device.screenshot`, `device.network_test`.
- Consent UI for each device action, plus the OS dialog where required.
- Troubleshooting flow with diagnostics, a proposed fix, and verification.
- Push notifications for approvals, secret requests, failures, and long-task completion, with a payload of only an event ID and a deep link.
- Offline message queue and reconnect, with idempotent client message IDs.
- Screenshot protection on sensitive screens, encrypted local cache, logout wipe.
- Rooted or jailbroken device detection with a warning and admin policy.
- Mobile UI: single column, bottom sheet inspector, large targets, dynamic type, screen reader labels.

Deliverables:

- Android and iOS builds.
- Device action plugins with tests.
- Push service integration.
- Store-ready metadata and a privacy manifest for each platform.

Security gate:

- The app uses TLS with certificate pinning and refuses a pin mismatch.
- Tokens live only in the platform keystore.
- No device action runs without in-app confirmation and, where required, the OS dialog.
- No API exists for contacts, messages, photos, call logs, location history, or health data.
- No silent accessibility or input injection.
- Push payloads contain no secrets, commands, or personal data.
- Logout wipes the cache and revokes the push token.
- Sensitive screens are protected from capture.

Acceptance: on Android and iOS, sign in with biometrics, chat with an agent, run a command on a remote machine, approve a job from the phone, and fix a phone setting through a guided flow. Push delivers an approval. Airplane mode queues a message and sends it on reconnect.

Depends on: Phase 10.

### Phase 12: Hardening, red team, and release

Goal: prove the controls, document the residual risk, and ship a hardened release.

Work packages:

- Evals and regression suite: golden tasks per domain pack, model and prompt comparison, and a release gate.
- High availability: two hub instances, Postgres, shared queue, lease checks, failover, and drain.
- Backup and restore drill on the release candidate, with RTO/RPO verification.
- Red-team exercises: prompt injection, approval bypass, replay, credential read, DNS exfiltration, direct egress, persistence, package install, MCP abuse, mobile abuse, assistant action abuse, and sandbox escape.
- Sandbox profiles: Landlock and seccomp on Linux, restricted token and job object on Windows, sandbox profile on macOS, Capsicum or jail on FreeBSD.
- Optional high-assurance mode: an ephemeral VM or microVM per job with a read-only base and explicit mounts.
- Load tests for many machines, jobs, terminals, and approvals.
- Fuzz protocol, parser, and policy inputs.
- Penetration test and independent security review.
- Incident response runbook, secret rotation drill, backup and restore drill.
- Cross-platform acceptance on Linux, Windows, FreeBSD, and macOS.
- Publish the security whitepaper, residual risk, and operations guide.
- Final release signing and SBOM publication.

Deliverables:

- Red-team report with fixes.
- Independent review report.
- Hardened release artifacts and security docs.
- Rotation, backup, and incident runbooks.

Security gate:

- Every security invariant has a passing test.
- No open critical or high finding from the review.
- The sandbox profiles block the red-team corpus on each supported OS.
- The agent cannot exfiltrate data in `none` mode.
- The approval flow has no bypass found by the red team.
- Release signatures and SBOMs verify.

Acceptance: all acceptance checks from the earlier phases pass on the release build. The red-team report is closed. The residual risk is documented. The release is signed and reproducible.

Depends on: Phase 10 and Phase 9. When the optional Phase 7 or Phase 11 tracks are enabled, they must also be complete.

### Phase 13: Teams and cross-user collaboration (Version 2, after 1.0)

Goal: let an owner invite other people to a shared project without ever sharing a credential or spending another person's tokens without consent.

This phase is not part of the first release. It starts only after 1.0 is shipped; the two design questions Appendix D once left open are answered in ADR 0005.

Work packages:

- Scope columns and repository layer: every user-facing table carries a team scope, and every query goes through the scoped repository. A lint test fails on raw table access outside it.
- Accounts and identity: member records, invite tokens, acceptance, suspension, removal, and offboarding report.
- Roles as data with the built-in role set from §7.45.3, permission evaluation on role, scope, and resource, and protection of the last `team_owner`.
- Shared projects: ownership transfer, membership independent of team, shared visibility levels, and the shared-project banner.
- Review processes as data: steps, quorum, required roles, holdout check, and stakeholder sign-off. Hub-computed status from signed facts.
- Separation-of-duties enforcement, author-never-signs, and reviewer load assignment.
- Per-user provider credentials kept separate. Grant editor with provider instance, model allowlist, purpose, and caps.
- Router integration: grants evaluated after project policy, hard caps, cost attribution per call, and refusal reasons.
- Access requests and the requests inbox: allow once, task, project, standing with cap, deny, deny always. Request-bound approvals.
- Notification fan-out for requests, with no secrets in the payload.
- Machine and resource sharing by grant, with the intersection-of-policies rule and host-owner stop.
- Federation: hub key publication, explicit pairing, signed and replay-protected messages, peer revocation.
- Access review: quarterly generation, unused-permission report, approval-pair report, and export.
- Team audit export, scoped to `project` and `team` visibility only.
- Adapters for GitHub teams and Tailscale groups that map into membership and never become the source of truth.

Deliverables:

- Team, member, role, grant, and request features with UI from §9.
- Federation protocol and pairing flow.
- Access review report and export.
- Migration from the single-owner schema with no data loss.
- Threat-model update and a red-team pass on cross-user abuse.

Security gate:

- No path spends another user's tokens without a recorded approval bound to that request.
- No credential is readable by any user other than its owner, including a `team_owner`.
- A cap is enforced server-side and cannot be raised by a request from a client.
- Removal and revocation take effect within one minute.
- Private records stay unreadable in the API, the UI, the model context, and search.
- Peer messages fail closed on an unknown key, a stale nonce, or an expired window.
- Every cross-user action is attributed to both identities in the audit log.

Acceptance: the acceptance list in §7.45.13 passes on the release build. A three-member team completes a shared project through author, reviewer, and stakeholder steps, with a cross-user model call that is approved once and then capped.

Depends on: Phase 12. Optional. Not part of initial setup.

## 13. Security architecture

Security principles:

- Least privilege for users, services, agents, and API keys.
- Defense in depth. The tailnet, hub login, machine secret, policy, and audit are separate controls.
- Fail closed. A policy error, a timeout, or a missing secret stops the action.
- The model is untrusted. Model output never executes directly. Every action passes a typed tool boundary and the policy layer.
- The network is untrusted. Even tailnet traffic uses TLS and hub authentication.
- Secure defaults. No public bind, no Funnel, no API access, no allow-all mode, no tool without approval when the action is a write.
- Minimize secret exposure. Secrets stay on the hub or the agent that needs them. Never put secrets in URLs, logs, or `argv`.
- Small attack surface. Few dependencies, strict parsing, bounded inputs, and no dynamic plugin loading in the hub process.

Control matrix:

| Area | Controls |
|---|---|
| User auth | Argon2id hashes, password strength check, login rate limit, lockout, session rotation on login, logout invalidation, TOTP or WebAuthn step-up for R3 |
| Sessions | HttpOnly, Secure, SameSite=Strict cookies for web. Bearer session for desktop. Short lifetime. WebSocket ticket, not a token in the URL. |
| Authorization | Roles, object-level checks on every machine, job, conversation, artifact, and key. No IDOR. Per-machine access lists. |
| API keys | `aer_` prefix, 32 random bytes, hash at rest, show once, scopes for models and machines, per-key rate limit, revocation, last-use audit |
| Transport | TLS 1.2 or 1.3 only, HSTS, secure cookies, `wss` only, no mixed content, optional certificate fingerprint pin for agent enrollment |
| Hub network | Loopback bind by default, Tailscale Serve for TLS, Funnel rejected, startup check for non-loopback without TLS |
| Agent | One-time enrollment, 32-byte machine secret, `0600` secret file, local policy enforcement, unprivileged user by default, no inbound port |
| Process execution | Typed request, no shell for file operations, process group kill, timeout, resource limits, sanitized environment, working directory roots |
| File operations | Canonical paths, allowed roots, symlink and reparse point checks, no-follow open where possible, expected SHA-256 on write, patch base hash |
| Policy | Four modes, hard deny list, ordered rules, per-machine overrides, approval timeout, audit of every policy change |
| Capabilities | Explicit per-machine grants for one owner. Default on: metrics, read exec, file read. Default off: write, PTY, egress, install, services, power, credentials, persistence, agent admin. |
| Destructive actions | Risk classes R0-R3. R2 and R3 always need a per-action human approval, even in allow-all mode. R3 uses step-up auth and typed confirmation. |
| Approval grants | Ed25519-signed, bound to the action hash, single-use, at most 2 to 5 minutes, nonce store, agent-side verification |
| Egress | Default no job network. `hub` or scoped allowlist only. Enforced by network namespace, firewall, or sandbox, not by command parsing. |
| Resource access | Separate grant from machine access, ACL and sensitivity checks, remote execution preferred, registered-resource-only proxy, fixed protocol and port, expiry and rate limits, audit without payload |
| Resource claims | Declared, probed, or verified status. A claim is never an authorization. Offline and denied resources are excluded. |
| Transport | Tailscale or direct LAN. Direct LAN requires mutual TLS 1.3, a private CA, SAN verification, a machine certificate plus the machine secret, a subnet allowlist, and no plaintext fallback. |
| Network mode fallback | Endpoint preference order with backoff and no flapping. Transport never changes authorization. |
| Anti-exfiltration | Protected credential paths, output redaction, read volume limits, egress monitoring, DNS blocking, alerts |
| Anti-spyware | Persistence watcher, process tree cleanup, no daemons, package install verification, no plugins, no hidden capabilities |
| Screen capture | On by default, no expiry. Visible indicator, audited. Local sensitive-content detection, quarantine, redacted preview, and a user decision: delete now, delete at end, or retain with a reason. |
| Setting changes | Catalog only, user warning with impact, scope and expiry, step-up for sensitive settings, security floor enforced, one-click revert, audit without secrets |
| Media capture | Off by default, explicit consent plus third-party consent for audio and video, visible indicator, duration and idle limits, encrypted storage, 7-day retention, admin and regulatory denies |
| Clipboard and input | Off by default, per-use approval, secret quarantine, no history, no polling, app-scoped input events, no raw keystrokes, OS-masked password fields |
| Cost routing | Capability filter, quality bar, cheapest capable model, escalation, user pin, budget cap, recorded decision. Never changes policy or capability. |
| Approved persistence | Explicit user request, R3 diff approval, marker blocks, backup, validation, one-click revert, `0600` permissions |
| Software install | Source allowlist, signature and key check, hash check, malware scan, static inspection, SBOM, sandbox detonation, user approval, inventory record |
| Kill switch | Local agent panic that stops all jobs and disables remote execution without the hub. Remote panic needs R3. |
| Squads | Per-bot identity, role capability intersection, no self-approval, no bot spawning, WIP limits, cross-squad isolation, per-bot audit |
| Workspace memory | Atomic versioned writes, locks, append-only logs, source citations, no secrets, prompt data labeling |
| Routines | Read-only default, idempotency keys, run records, auto-pause on repeated failure, budget caps |
| External integrations | Project allowlist and denylist, integrator-only writes, queue and pacing, no blind retries, human approval for merge, close, delete, and force-push |
| Secret broker | Short-lived leases, role and task scoping, log masking, no storage in workspace, memory, transcripts, or artifacts |
| Lab resources | Exclusive locks with TTL, snapshot and delete are R3, evidence provenance, gateway access |
| Sandboxing | Declarative rule sets with per-rule toggles, presets, mandatory floor, OS-specific backends, enforcement reporting, drift detection, and a test console |
| Model providers | Multiple instances, key pools with quotas and health, encrypted keys, per-key attribution, no key sharing without a grant |
| Projects | Per-project providers, keys, budgets, domain pack, roots, sandbox profile, and routing. Cross-project key use is refused. Explicit switch, audited move, R3 delete. |
| Project bindings | Ordered resolution: tool call, task, conversation, bot, API key, schedule or trigger, machine, owner default. Locked bindings win. Prompt only when ambiguous. |
| Project fit | Local signals plus an optional cheap classifier. Strong mismatch prompts before the call. Continue once, switch, always allow for the project, deny, or cancel. Never silent. Audited. |
| Repository | Private `Ordinatude-Labs/aerie`, `main` protected, `Apache-2.0`, documentation as the design source of record under `docs/`. |
| Pricing and discounts | Cost tier, discount and expiry, free quota tracking, price source and confidence, local zero cost, re-check on schedule and at conversation start |
| Deferred work | Background queue with deadline class, cost ceiling, no writes or approvals, queue depth and spend caps |
| Right-sizing | Suggestion card with saving, risk, and fallback; allow/allow always/deny/deny always; scoped and revocable preferences; never overrides capability or quality |
| Workspace hygiene | Usage report, thresholds, one consolidated notice, dry-run cleanup proposal, protected current-task set, trash with restore, per-scope approval |
| Context hygiene | Usage meter, compaction at thresholds, focus hints, preserved decisions and references, full output kept on disk |
| Desktop containers | Rootless runtime, signed and digest-pinned images, headless virtual display, no host mounts, host network, or runtime socket, seccomp and MAC profile, resource and disk caps, egress `none` by default, lifetime and idle expiry |
| Desktop image | Lightweight Ubuntu LTS variants with size and startup budgets, open-source theme packs only, host-matched locale, keyboard, time zone, and DPI |
| Playbooks | Signed and versioned, typed steps, evidence per step, checkpoint approvals, no capability or policy grant, pinned version per run |
| Fleet operations | Scoped emergency stop with step-up resume, local kill switch, signed encrypted backups, restore drills, optional HA with Postgres and single-dispatch lease |
| Memory | Scoped entries with source citations, review before write, edit, pin, forget, local embeddings, excluded from external calls unless enabled |
| Notifications and escalation | Channel rules, quiet hours, digests, payloads without secrets, reviewed escalation bundles with grants |
| Governance | Policy and prompt bundles in Git with canary and rollback, what-if replay, signed evidence bundles, immutable audit export, org and workspace isolation, residency enforcement, eval release gate |
| Assistant actions | Draft-first email, per-message approval, recipient caps, duplicate detection, injection labels, time zone and conflict checks, short holds, R3 bookings, user-completed checkout, DLP, audit without body content |
| Mobile apps | TLS with certificate pinning, Keystore or Keychain tokens, biometrics for R2 and R3, chat-only scope, consent for every device action, no contacts, photos, messages, location, or health APIs, push payloads with only an event ID and deep link |
| Takeover | Hub-relayed display over TLS, short-lived ticket, one controller, agent input paused, handback note, no keystroke recording, no port exposure |
| Subtasks | Typed input and output, model tier, no tools by default, parent capability ceiling, schema validation, escalation, depth and budget caps |
| Updates | Signed manifest, pinned and revoked keys, min version and protocol range, canary rollout, maintenance window, side-by-side install, health check, automatic rollback, offline bundle |
| Integrity | Agent self-hash, service file hash, hub expected hash, quarantine on mismatch |
| Model boundary | Tool schemas, argument validation, output treated as data, tool output labeled and quoted, truncation and summarization, max turns |
| Prompt injection | Policy runs outside the model. Writes need approval. Tool output cannot change policy. Approval preview shows the exact command. |
| Plugins and MCP | Signed and pinned manifests, declared permissions only, out-of-process sandbox, egress allowlist, schema validation, quarantine, no raw secrets or master key |
| Use-case neutrality | Domain-neutral core primitives, optional domain packs, no hardcoded vendor or software workflow |
| Secret requests | Human-only secure prompt, value never in model context or chat, short-lived lease, FD or pipe injection, zeroization, output redaction, audit without the value |
| Secret providers | First-party signed plugin, encrypted provider token, vault and item allowlists, strict reference parsing, no listing, rate limit, health, rotation |
| Injector | Separate process, one-way pipe to the child, lease and job validation, no network, no filesystem, no logging, fail closed |
| Message queue | Server-authoritative queue with revisions, queue/steer/interrupt/pause, safe points, idempotent client IDs, durable delivery, multi-client sync |
| Agent messaging | Signed human origin, squad-scoped routing, hop and rate limits, loop detection, at-least-once delivery with dedupe, visible threads, thread tree stop |
| Scheduling | Durable runs, single-dispatch lease, IANA time zone, DST handling, missed-run and overlap policies, budgets, no approval bypass |
| Triggers | HMAC and timestamp, replay cache, schema validation, filter, dedupe and debounce, rate limits, source allowlist, simulate tool, no policy or approval rights |
| Web UI | Strict CSP, no `v-html`, sanitized Markdown, CSRF token, origin checks, frame denial, dependency audit |
| WebSocket | Origin check, short-lived ticket, message size limit, per-connection rate limit, compression disabled for sensitive frames |
| Provider calls | Server-side key, HTTPS base URL, optional custom headers, no key in browser, request timeout, response size limit, SSRF checks on admin URLs |
| MCP | Hub-hosted by default, explicit enable, tool allowlist, schema validation, same policy layer, egress restriction where possible |
| Data at rest | SQLite file `0600`, data directory `0700`, AES-256-GCM for provider and MCP secrets, encrypted backups optional |
| Audit | Append-only table with a hash chain, actor, machine, action, request ID, timestamp. Export for external retention. |
| Supply chain | Lockfiles, `cargo-deny`, `cargo-audit`, `pnpm audit`, signed releases, SBOM, pinned CI actions |
| Signed transfer | Per-agent Ed25519 keys, signed manifest, per-chunk and Merkle hashes, nonce and expiry, trusted pairs, signed receipt, DLP checks |
| Operations | `doctor`, secret rotation, backup and restore test, incident runbook, upgrade rollback, health checks |
| Quality gate | Ships in the first release and is enabled per project. Signed criteria and hashes, guards as pure functions over hub facts, state capabilities and budgets, hub-only status, read-only check paths, per-role signing, holdout examples, hash-verified evidence bundles, claim matching, family-separated review, planted defects, measured recall |
| Work authority | A bot can propose a transition, a gap, a block, a confusion, or a contest. It can never sign, approve, set state, or remove its own gate |
| Unknown failures | Closed state set, open failure set, implicit `unclassified` transition, freeze and snapshot, family-absent triage, promotion to a named failure type, no timer release |
| Learning | Retrospectives classified by mechanism, recurrence thresholds, guardrails as deterministic checks with sabotage and clean fixtures, fixture suite, quarterly retirement, guardrails cannot approve |
| Watch system | Detector set, `S0` to `S3` tiers, `S0` kill switch and quarantine, off-host dead-man's switch, 35-day drill requirement, noisy-detector report |
| Substitution | Every external service behind a trait and a shared conformance suite, declared capabilities, no mandatory hosted dependency, no vendor telemetry without consent |
| Teams (v2) | Per-user credentials that are never shared, provider grants with model allowlists and hard caps, request-bound approvals, cost attribution to the paying user, private visibility enforced in the store, role-scoped permission checks, separation of duties, scoped repository layer with a tenancy lint test, pinned peer keys, signed and replay-protected federation messages, immediate revocation |

Security gates for every phase:

- Threat model updated for the new feature.
- Unit tests for authorization and input validation.
- No new `unwrap()` or `expect()` in production paths.
- `cargo clippy`, `cargo deny`, and `pnpm audit` pass.
- A manual review of the diff for secrets and unsafe defaults.

## 14. Threat model highlights

- A compromised agent can run commands on its own machine. Limit the blast radius with an unprivileged service account, hardened mode, local deny policy, and job sandboxing.
- A rogue agent or a compromised dependency tries to exfiltrate data. Default-deny job egress, block DNS, protect credential paths, redact output, monitor connections, and alert on volume anomalies.
- A rogue agent tries to install spyware or persistence. Block writes to persistence locations unless approved, kill the process tree on exit, verify installers, and revert unexpected persistence.
- A malicious package or a typosquatted name is installed. Require a trusted publisher, signature, hash, malware scan, static inspection, SBOM, and explicit approval of the exact hash.
- A signing key is compromised or revoked. Check revocation and expiry. Pin keys. Support rotation. Keep the root key offline.
- A hub signing key is stolen and used to forge approvals. Store the key encrypted with the master key or in the OS keystore or TPM. Pin the public key on agents. For high-assurance machines, require a WebAuthn user signature and a local approval for R3.
- An attacker replays an approval or changes the command after approval. Bind grants to the action hash, use a nonce, set a short expiry, and re-validate on the agent.
- A model or API key tries to approve a destructive action. Approval is a human-only endpoint with step-up authentication. The model, agent, and API key cannot approve.
- A stolen enrollment token creates a rogue machine. Use one-time tokens, short expiry, and admin approval for new machines.
- A stolen user session controls the fleet. Use short sessions, HttpOnly cookies, CSRF protection, and step-up approval for destructive actions.
- A stolen OpenAI API key can control the fleet. Bind each key to a user, a policy, a model list, and a machine list. Show the key once. Rate limit it. Audit it. Allow revocation.
- A caller uses the OpenAI API to bypass approval. Enforce the same policy layer for API requests. Route approvals to the key owner. Fail closed on timeout.
- Prompt injection from command output can mislead the planner. Treat tool output as untrusted. Keep policy enforcement outside the model. Require approval for writes. Quote and label output in the context.
- A malicious MCP server can return crafted content. Use the same policy and approval layer. Restrict network egress for MCP servers when possible.
- Screen capture exposes sensitive content on the user's desktop. Detect locally before upload, quarantine flagged captures, show a redacted preview, default to delete, and send only the redacted copy to a model. Refuse capture on a locked or secure desktop.
- An agent changes a setting silently or widens its own scope. Use a catalog, a user warning, scope checks, a security floor, and audit.
- Audio or video recording breaks consent law or records bystanders. Require explicit consent plus a third-party consent confirmation, show an indicator, cap duration, and allow a regulatory deny.
- Clipboard or input capture leaks secrets or keystrokes. Quarantine secrets, keep no history, scope input to one app, and mask password fields.
- A user keeps a sensitive capture by mistake. Require a typed reason for retain, show a persistent sensitive badge, exclude it from default exports, and delete it at the chosen date.
- Cost routing chooses a weak model that misreads a task or a tool result. Keep policy outside the model, validate tool calls, escalate on failure, and never remove approvals for cheaper models.
- A persistence change opens a back door. Require an explicit user request, show the exact diff, validate the key or profile syntax, back up the file, allow one-click revert, and audit the change.
- A squad bot with external write access changes work items or merges code. Only the integrator role holds write tokens. Use allowlists and denylists. Require human approval for merge, close, delete, and force-push. Log every call.
- A compromised bot poisons shared memory or the task board. Require cited sources, validate reports, keep version history, allow revert, and require human review for decisions.
- A bot leaks credentials through chat, workspace files, memory, or artifacts. Use the secret broker with short-lived leases. Mask secrets in logs. Scan workspace and transcript writes for secret patterns.
- A routine loops and burns budget or makes repeated writes. Use idempotency keys, budget caps, failure auto-pause, and a bounded retry policy.
- Concurrent bots corrupt a lab resource. Use exclusive locks with a TTL, snapshots, config hashes, and R3 for snapshot restore or delete.
- A file transferred between machines is tampered with or replayed. Require a sender signature, per-chunk and whole-file hashes, a Merkle root, a fresh nonce, an expiry, a trusted pair, and a signed receipt.
- An attacker substitutes a malicious release or blocks an update. Pin release keys, verify the manifest and hash, check revocation, enforce a minimum version, and use staged rollout with automatic rollback.
- A stolen update key signs a malicious build. Keep the root key offline, use a release key signed by the root, publish a revocation list, and require canary plus health checks.
- A downgrade reopens a fixed vulnerability. Block downgrades below the minimum version. Allow a signed rollback only with admin approval.
- A user disables a sandbox rule and weakens isolation. Keep a mandatory floor, require admin step-up and an R3 approval to change it, and report enforcement drift.
- A repo-supplied sandbox file weakens a machine. Allow tighten-only changes, reject unknown keys, and show the effective rule diff before use.
- A free promotion ends mid-task and cost rises. Record the expiry, re-check pricing, and re-route. Never assume a promotion is permanent.
- An agent silently switches projects and mixes billing or data. Use ordered bindings, a locked flag, an allowed-project list per bot, and prompts only when ambiguous.
- A work project uses a personal key and mixes billing or data. Scope keys to a project, refuse cross-project use, and warn on a mismatch.
- A key pool leaks usage across accounts. In v1 all keys belong to one owner. Attribute every request per key.
- A deferred queue grows without bound or spends too much. Cap queue depth and hourly spend, and expose the queue to the user.
- An agent over-uses cheap models and quality drops. Keep quality bars, schema checks, escalation, and a visible failure rate per model.
- A stored preference becomes stale or wrong. Scope it, show it in settings, allow revoke, and expire it optionally.
- A subtask escapes its parent's limits. Enforce the capability ceiling, no writes, no approvals, no delegation, and depth and budget caps.
- A stale price causes a bad routing choice. Show price confidence and exclude unknown-price models from cost-first routing.
- A plugin hides a capability or escalates its permissions. Declare all permissions in a signed manifest, deny undeclared calls, run out of process, and require a new approval when permissions change.
- A secret leaks through the model, the transcript, logs, or artifacts. Use a human-only prompt, never place the value in the model context, inject only into the child process, redact output, and audit without the value.
- A 1Password service account token is over-scoped or stolen. Scope it to the minimum vaults, store it encrypted, never show it again, restrict resolution to allowlisted references, and rotate with step-up authentication.
- A bot tries to enumerate secrets. Deny listing and search, allow only explicit references, and audit every attempt.
- Agents relay a forged human instruction. Mark origin in the hub, sign it, reject bot-set `origin=human`, and show an origin badge.
- A message loop burns budget. Cap hops, rate, and inbox depth, and detect cycles in the message graph.
- A trigger is replayed or forged. Require HMAC and a fresh timestamp, keep a replay cache, validate the schema, and allowlist sources.
- A schedule bypasses approval. Keep the approval layer at run time and never let a schedule approve.
- A schedule double-fires after a restart or between two schedulers. Use a dispatch lease and advance the next run before dispatch.
- An event storm overwhelms the hub. Cap per-trigger and per-source rates, coalesce bursts, and alert.
- A steer or interrupt corrupts work in progress. Apply it only at a safe point, and never inside a write, an approval grant, a secret injection, or a transfer commit.
- Two clients race on the same conversation. The server queue is authoritative, revisions reconcile optimistic UI, and duplicate client IDs are ignored.
- A domain-specific assumption creeps into the core. Keep branches, pull requests, work items, and vendor names inside optional packs and adapters, and test the core with the Generic pack only.
- A deployment has no code or ticketing system. The Generic pack must pass the full acceptance suite with machines, tasks, artifacts, and approvals only.
- Secret leakage in logs or UI. Redact tokens and keys. Encrypt secrets at rest. Never send provider keys or API keys to agents.
- A Tailscale account or tailnet compromise gives network reachability. Require MFA. Use ACL tags and grants. Require device approval. Consider tailnet lock. Keep hub login and machine secrets as a second control.
- A misconfigured Funnel or bind exposes the hub to the internet. The installer and doctor reject Funnel. The hub refuses a non-loopback bind without TLS.
- A forged Tailscale identity header bypasses login. Trust the headers only from loopback through Serve. Do not enable header login in v1.
- An installer download is tampered with. Verify SHA-256 and a release signature. Do not pipe remote scripts to a shell by default.
- A secret appears in the process list. Read tokens from a file or prompt. Zeroize memory. Redact logs.
- A bot reports success that it did not earn. Lock the checks away from the worker, add holdout examples, fetch CI evidence by hash, and match typed claims against it. A contradiction is `S0`.
- A verifier approves its own family's work. Bind verifier, worker, and check author to different model families, remove the worker transcript from the verifier context, and refuse a routing fallback in the same family.
- A verifier is quiet because it does nothing. Plant defects in a sample of reviews and report the recall lower bound over 30 seeds. Score precision as well as recall.
- A test is weakened inside the worker's own writable roots. Use read-only mounts, per-role commit signing, and a path policy read from the base branch.
- A worker overfits to the visible examples. Keep a holdout store the worker cannot read, report only the scenario ID, and rotate the failing row after a fix.
- An evidence bundle is swapped after the fact. Verify the manifest hash from the commit status and the bundle hash before use. Quarantine a mismatch.
- A hidden example set leaks. Keep it outside every machine the worker can reach, and never return a value from the holdout run.
- An unmodeled event slips through a path nobody designed. Send every unhandled event to `unclassified` and never let a timer release a task.
- A board shows a status the hub did not set. The hub is the only writer. A reconciler reverts and alerts.
- A detector rots and silently stops firing. Drill every `S0` and `S1` detector monthly. A detector without a drill in 35 days counts as absent.
- A guardrail passes on empty input. Ship a sabotage fixture and a clean fixture with every guardrail, and alarm when the sabotage fixture stops firing.
- The hub host fails and no alert leaves the machine. Ping an external dead-man's switch every minute from the hub, so silence itself is the alert.
- A quality metric becomes a target. Never show escaped-defect rate, recall, or catch share to a bot. Pair every rewarded behavior with an unpredictable audit.
- Cost routing erodes review independence. Treat family separation as a hard constraint and fail closed when no valid model fits the budget.
- An optional seam is unverified. Give every substitute a shared conformance suite and declared capabilities. Refuse a feature a substitute cannot support.
- A teammate routes work onto someone else's key. Allow only explicit grants with a model allowlist and hard caps, bind each approval to the request hash, and attribute every call to the paying user.
- A team owner reads a member's private data. Enforce private visibility in the store and the scoped repository layer, never in the UI, and make admin reads impossible by design.
- A shared-hub query misses a team filter. Route every read through the scoped repository and fail the build when raw table access appears outside it.
- A reviewer signs their own work or trades approvals. Enforce separation of duties and author-never-signs in the hub, and report approval pairs over time.
- Role additions accumulate into broad access. Review roles and grants quarterly, report unused permissions, and set a review date on every non-builtin role.
- An invite link is forwarded to an outsider. Use single-use tokens with a short expiry, bind the email where configured, and notify the inviter on acceptance.
- A rogue hub claims a team identity. Pair explicitly, pin peer keys, display fingerprints, and refuse unpaired, stale, or replayed messages.
- A departing member keeps a token. Revoke on removal, kill the team-scoped sessions, and lapse every outstanding grant and approval within one minute.

## 15. Risks and mitigations

| Risk | Mitigation |
|---|---|
| `portable-pty` does not build on FreeBSD | Add a small `libc` PTY backend behind a platform trait. Spike this in phase 1. |
| Tauri does not support FreeBSD | Use the web UI on FreeBSD. Document it. |
| NeuralWatt streaming tool-call format differs | Build a tolerant parser. Test against live responses. Add fixtures from real responses without secrets. |
| A provider has a different OpenAI dialect | Use a thin provider adapter with capability flags. Test pass-through and fleet mode against OpenAI, NeuralWatt, and one local provider. |
| A provider does not support tools | Block fleet mode for that model. Show the problem in setup and in the model picker. Allow a proxy-only model. |
| Prompt injection leads to unsafe commands | Treat model output as untrusted. Enforce policy in the hub and the agent. Ask for writes. Audit all actions. |
| Long output fills the context | Truncate and summarize. Keep full output in SQLite and artifacts. |
| Many terminals exhaust hub memory | Bounded buffers per terminal. Limit concurrent terminals per user and machine. |
| Cross-platform path and shell differences | Use typed OS-specific command builders. Test on each OS. Do not build shell strings in the agent. |
| Tailscale is unavailable | Support a direct LAN or localhost mode with TLS. Do not bind to `0.0.0.0` without TLS. |
| The user cannot complete Tailscale login on a headless host | Support `--qr`, an auth key from a file, and a printed login URL. Support local-only mode. |
| FreeBSD lacks `/dev/tun` | Run `tailscaled` with `--tun=userspace-networking`. Serve and outbound connections still work. |
| Tailscale Serve or HTTPS is not enabled in the tailnet | The installer stops and prints the exact admin console steps. The doctor repeats the check. |
| A user enables Funnel by mistake | The doctor and hub startup detect an active Funnel and refuse or warn. Document the risk. |
| A malicious package passes the scanner | Use signature and publisher checks first, run static inspection, include SBOM and vulnerability checks, and allow sandbox detonation for unknown publishers. |
| A compromised upstream publisher key | Pin keys, check revocation and expiry, support rotation, and use transparency logs where available. |
| Exfiltration through an approved network allowlist | Require a destination list, a time limit, and an approval. Monitor byte volume. Keep the default at `none`. |
| Sandbox bypass on an unsupported OS | Report the enforcement level in the UI and doctor. Require the high-assurance VM mode for the strongest guarantee. |
| A hub signing key is stolen | Store it with the master key or in the OS keystore or TPM. Pin the public key on agents. Rotate with a signed message and admin approval. Require WebAuthn and local approval for R3 in high-assurance mode. |
| Approval fatigue causes users to click allow | Show the exact command and risk class. Use step-up for R3. Add rate limits and alerts for repeated approvals. Never add a blanket allow for R2 or R3. |
| A job leaves a hidden daemon | Kill the process tree at job exit, monitor persistence locations, and alert on long-lived processes. |
| A scanner or signature database is stale | Record signature age. Fail closed or require a local override when the age exceeds policy. |
| An agent silently enables a costly or private setting | Catalog plus user warning, impact badges, scope and expiry, security floor, and one-click revert. |
| Audio or video captures a bystander | Explicit consent, third-party confirmation, visible indicator, duration cap, and regulatory mode. |
| Clipboard or input capture leaks data | Secret quarantine, no clipboard history, app-scoped events, no raw keystrokes, and OS-level masking. |
| Screenshot capture leaks sensitive data | On by default but detected locally before upload: window denylist plus OCR patterns, quarantine, redacted preview, default delete, end-of-task deletion, retain only with a reason, safe copy only to vision. |
| A cheap model makes a poor decision | Quality bar per task class, tool-call schema validation, escalation on failure, user pin, and no change to policy or approval behavior. |
| A persistence change breaks access or opens a back door | Exact diff approval, syntax validation, backup, atomic write, one-click revert, and permission checks. |
| A squad burns tokens with too many bots or routines | Per-bot and squad budgets, WIP limits, routine caps, degrade mode, and auto-pause on repeated failure. |
| Shared workspace files conflict or get overwritten | Atomic versioned writes, short-TTL locks, append-only logs, visible diffs, and history. |
| Bot identity sprawl and stale tokens | Bot count limit, per-bot tokens, rotation, disable, and a squad map that shows unused bots. |
| External integration rate limits or bans repeat | Queue and pacing, no blind write retries, backoff, and a visible queue depth. |
| A lab resource is corrupted or wiped | Exclusive locks with TTL, snapshots, config hashes, R3 for destructive actions, and evidence provenance. |
| A transfer is large and resumes badly | Chunked transfer with per-chunk hashes, a Merkle root, a stable manifest and nonce, and staging cleanup. |
| An update fails and bricks a machine | Side-by-side install, pre-start self-check, atomic switch, health check, automatic rollback, and two known-good versions. |
| An update origin is blocked or compromised | Origin allowlist with TLS, offline mirror, signed manifests, pinned keys, and revocation checks. |
| A disabled sandbox rule weakens a machine | Mandatory floor, admin step-up and R3 for floor changes, enforcement reporting, drift detection, and per-rule negative tests. |
| A free model promotion ends and costs spike | Discount expiry, scheduled price refresh, re-route, and price confidence display. |
| A key pool hits a quota or rate limit | Health checks, quarantine, failover within the instance, quota tracking, and clear errors. |
| The background queue starves interactive work or over-spends | Priority scheduling, queue depth cap, hourly spend cap, and user-visible controls. |
| The product assumes code work and fits nothing else | Generic core primitives, Generic pack as default, domain packs as signed data, and adapters behind a connector interface. |
| A plugin escalates permissions or hides a tool | Signed manifest, declared permissions, out-of-process sandbox, unlisted-tool denial, and a new approval on permission change. |
| A secret leaks through a prompt or a log | Human-only secure prompt, no value in model context, FD or pipe injection, zeroization, redaction, and audit without the value. |
| A secret provider token is over-scoped or expired | Minimum vault scope, encrypted storage, allowlisted references, health checks, rotation, and clear error classes. |
| A steer lands mid-write | Safe-point checks, explicit interrupt confirmation, and rollback or completion before the next model turn. |
| A message loop or flood costs money | Hop, rate, and inbox limits with cycle detection and an alert. |
| A cheap model is used for a task it cannot handle | Quality bar, schema validation, automatic escalation, and no re-suggestion until it passes. |
| Cross-workspace access leaks data | Workspace-scoped objects, membership checks on every request, grants for cross-workspace access. |
| A policy change is applied without review | Git bundles, review, version pin, canary, rollback, and the version recorded per run. |
| A provider breaks a residency rule | Region and processing tags, routing exclusion, and a data-processing record. |
| An outbound email is sent by mistake | Draft-first, per-message approval, duplicate detection, recipient warnings, and no auto-send. |
| A booking charges the wrong amount | R3 on the exact quote, re-check at checkout, user-completed payment, and no stored card data. |
| A calendar invite goes to the wrong time or people | Explicit time zone, conflict check, attendee preview, and per-event approval. |
| An agent switches project without asking | Ordered bindings, locked bindings, allowed-project lists, and audited resolution. |
| A project uses the wrong key | Project-scoped key allowlists, refusal with both project names, and a mismatch warning. |
| A phone is lost or stolen | Biometrics, short sessions, platform keystore, remote revocation, push token revocation. |
| A device action changes a setting silently | In-app confirmation, OS dialog where required, R2 or R3, audit. |
| Push leaks sensitive content | Event ID and deep link only; details fetched over the authenticated channel. |
| A proxy is used as a network pivot | Registered resources only, fixed protocol and port, no arbitrary hosts, short expiry, rate limits, and audit. |
| A machine falsely claims a resource | Claims are evidence only, never authorization; ACL grants and verification status decide. |
| Credentials leak across machines | Secrets resolve and inject on the owning machine only. |
| A container escapes the sandbox | Rootless runtime, no privileged mode, no host namespaces, no runtime socket, no mounts, seccomp and MAC, and resource caps. |
| The agent acts during user takeover | Exclusive control state, automation pause, banner, and explicit handback. |
| A takeover session leaks or is recorded | Hub relay, short-lived ticket, recording off by default, and no open port. |
| Cleanup deletes something needed | Protected current-task set, pending-reference exclusion, dry-run preview, user approval, trash with 7-day restore. |
| Context compaction loses a decision | Structured retention of decisions, paths, hashes, approvals, and open tasks; full output on disk; compaction audit. |
| A preference silently pins a bad model | Scoped preferences, visible settings list, revoke, optional expiry, and a per-model failure rate. |
| A subtask escapes its parent's scope | Capability ceiling, no tools by default, no writes or approvals, depth and budget caps. |
| A trigger is spoofed or replayed | HMAC, timestamp window, replay cache, schema validation, and source allowlist. |
| A schedule double-fires or misses runs | Dispatch lease, advance-then-dispatch, DST tests, and explicit missed-run policy. |
| Two clients duplicate a message | Client message IDs, server revisions, and idempotent delivery. |
| A direct LAN port is reachable from the wrong subnet | Single-interface bind, subnet allowlist, firewall rules, and doctor checks. |
| A LAN attacker spoofs the hub or an agent | Mutual TLS with pinned CA, SAN check, client certificate bound to machine ID, plus machine secret. |
| A direct endpoint fails and the agent flaps | Preference order, connect timeout, backoff, and re-evaluation only after a failure or config change. |
| The upfront cost of state machines blocks adoption | The gate is enabled per project and limited to work with a checkable result. Machines are data files in the policy bundle, not code, so a new process is a review, not a release. |
| A bot games a quality metric | Never show the metric to a bot. Pair every reward with an unpredictable audit. Record honest blocks, gaps, and self-reports as success. |
| A holdout set is too small or leaks | Keep it outside the worker's reach, rotate a row after each fix, and cap how many rows one task can consume. |
| Planted-defect scoring is noisy | Use deterministic transforms and overlap scoring, require 30 seeds, and report the lower bound, not the point estimate. |
| Review by a different family costs more | Accept the cost for verification only. Keep cheap routing for titles, summaries, classification, and first-pass triage. |
| A guardrail duplicates another check or adds noise | Keep one registry, run the fixture suite, review quarterly, and report noisy detectors for retirement. |
| Detector drills take time and are easy to skip | Make the drill a scheduled routine with a record, and report a missing drill in the UI instead of trusting intent. |
| A teammate spends another member's tokens without consent | Grants only, hard caps, request-bound approvals, per-call attribution, and a refusal when no approval exists. |
| A team owner overreaches into private data | Private visibility enforced in the store and the repository layer, no impersonation, and no administrative read path. |
| Role creep grants broad access over time | Roles as data with a review date, quarterly access review, unused-permission report, and an approved diff for every change. |
| A departing member keeps access | Immediate revocation, team-scoped session kill, grant lapse, and an offboarding report. |
| A rogue peer hub impersonates a team | Explicit pairing, pinned peer keys, fingerprint display, signed messages, and replay protection. |
| A shared-hub deployment leaks across tenants | Scoped repository layer as the only data path, tenancy lint test, and row-level checks in every query. |
| A team review becomes a rubber stamp | Separation of duties, author-never-signs, quorum on signed facts, approval-pair reporting, and holdout checks. |
| Cross-user work is hard to bill | Per-call attribution records, monthly reconciliation against provider usage, and a 13-month retention window. |
| The off-host alert path becomes another dependency | Support several sinks, keep the ping payload minimal, and document the setup in the installer. |
| A substitution seam hides a capability gap | Declare capabilities per implementation and run the shared conformance suite before the hub enables the feature. |
| The quality layer tempts the team to skip approvals | State the separation in the UI and in the docs: the quality gate never grants a capability, and an approval never marks work as verified. |

## 16. Decisions taken

- New standalone repository at `/home/rmarrs/code/aerie`.
- Hub and agent are Rust. UI is Vue 3 with Vuetify.
- Agents connect outbound to a hub on the tailnet.
- Target OSes: Linux, Windows, FreeBSD, and macOS.
- Version 1 is a single-owner installation: one account, one default workspace, no invites, no teams, no cross-user tenancy. Multi-user is Version 2.
- One local owner account in v1, with an optional TOTP or WebAuthn step-up. OIDC is a later extension.
- No default model provider. The owner enters a base URL and API key during setup.
- The hub exposes an OpenAI-compatible API in v1: `/v1/models` and `/v1/chat/completions`.
- The Aerie planner and pass-through proxy share one provider abstraction.
- Provider keys are server-side and encrypted. Per-user provider keys are a later extension.
- The web UI ships first, with the layout in §9. The Tauri 2 desktop app wraps it later for Linux, Windows, and macOS. FreeBSD uses the browser.
- The installer guides Tailscale setup and verifies HTTPS, MagicDNS, and the absence of Funnel.
- The hub binds loopback by default. Tailscale Serve is the recommended TLS terminator.
- Direct LAN mode is supported with mutual TLS, a private CA, per-agent client certificates, and a subnet allowlist. Tailscale is optional.
- The installer creates a master key, an admin bootstrap token, and least-privilege service units.
- Default policy: allow reads, ask before writes. R2 and R3 destructive actions always need a per-action human approval, even in `allow_all`.
- Approval grants are Ed25519-signed, bound to the action hash, single-use, and short-lived. The model, agent, API key, and MCP server cannot approve.
- Job network access is `none` by default. A job reaches the network only through an approved scoped allowlist.
- Protected credential paths are denied by default.
- Persistence changes, package installs, service changes, privilege escalation, and credential reads are destructive classes.
- Every software install must pass source, signature, key, hash, malware scan, static inspection, SBOM, and approval checks. The default is deny.
- Trusted publishers and release keys are pinned. Revoked or expired keys are refused.
- A local kill switch and a per-machine quarantine are always available.
- Screen capture is on by default with no expiry, a visible indicator, and an audit record. A sensitive capture is quarantined and the user chooses delete now, delete at end, or retain.
- An agent never changes a setting silently. It asks with the value, scope, duration, impact, and fallback. Sensitive settings need step-up authentication.
- Audio, video, clipboard, and input-event capture are optional and off by default. They need explicit consent, show an indicator, and have duration and retention limits.
- Sandbox rules are declarative and toggleable like editor lint rules. A mandatory floor cannot be disabled without admin step-up, an R3 approval, and an audit record.
- Multiple provider instances and key pools are supported. Keys stay on the hub and are never shared without an explicit grant.
- Playbooks add human checkpoints to repeatable multi-step work. A checkpoint is an extra gate, never a replacement for policy or approval.
- One scoped emergency stop pauses the fleet and needs step-up to resume.
- Backups are encrypted, signed, and restore-tested. HA mode is optional.
- Memory has source citations and can be reviewed, pinned, or forgotten.
- Policy and prompt bundles are versioned in Git. What-if replay, evidence bundles, and immutable audit export support audits.
- Every object is scoped to an organization and workspace.
- Email, calendar, scheduling, and reservations are supported. Email is draft-first, events and invites need approval, and bookings need R3 approval plus user-completed checkout.
- The mobile client is chat-only and runs work on a remote machine. It can help with the phone through explicit, confirmed device actions.
- An agent can discover a resource on another machine and use it. Remote execution is preferred. A scoped proxy is allowed only to a registered resource, with a grant and an expiry.
- Resource grants are separate from machine access. Credentials never move between machines.
- The agent can start headless Linux desktop containers for GUI work, with a signed lightweight Ubuntu image and no host access. The user can take over and hand back at any time.
- The container desktop matches the user's host OS look and feel by default, using open-source themes only.
- The agent reports storage and context pressure and proposes cleanup. It never deletes without a user decision, and never deletes live task data.
- Context compaction is suggested at 70 percent and required at 90 percent. It preserves decisions, approvals, paths, and hashes.
- Model right-sizing suggestions require a user decision. Allow-always and deny-always are scoped, stored, visible, and revocable.
- Agents can run typed subtasks on cheaper models. A subtask never exceeds the parent's capability and never writes or approves.
- Free, discounted, and local models carry explicit pricing metadata. Background work prefers them. Discount expiry re-routes automatically. Routing never changes policy, capability, or approval behavior.
- Deferred background tasks never perform writes or approvals.
- Prefer the least expensive model that can do the task, when the user enables cost-aware routing.
- `authorized_keys` and shell profile changes are allowed when the user explicitly asks. They are R3, diff-reviewed, backed up, and reversible.
- Squads are optional in v1. The default profile is Solo: one bot with tools, no task board, no routines.
- The quality gate is required in release 1.0 (Phase 9) and enabled per project. It does not depend on squads: gate roles are internal runtime roles, and the baseline evidence source is a local CI runner plus `git`.
- A profile is a template, not a workflow. Users can enable, disable, promote, or collapse it at any time without losing history.
- When squads are enabled: a coordinator, planner, workers, reviewers, support, security, and one integrator. Role names are domain-neutral.
- Only the integrator role holds external write tokens. Publish, merge, close, delete, send, and force-push need an explicit human approval.
- Credentials never travel through chat. Use the secret broker with short-lived leases.
- When a job needs a secret, the agent asks the human. The value goes only to the child process. The model and the agent logic never see it.
- 1Password is the first secret provider, with service account default and Connect server supported. Other providers follow the same interface.
- A user can stop, steer, interrupt, pause, or queue messages at any time. Steering applies at a safe point, never mid-write.
- Agents can message each other inside a squad. The human can relay through a coordinator. Human origin is signed and cannot be forged.
- Schedules support one-time, interval, and cron runs with time zone, missed-run, and overlap policies. They never bypass approval.
- Event triggers use signed webhooks, API pings, machine events, connector polls, and MCP events, with replay protection.
- Plugins and MCP servers are signed, pinned, and permission-declared. Undeclared tools and capabilities are denied.
- The core is domain-neutral. Domain packs are signed data bundles, and Azure DevOps, GitHub, Jira, source control, and ticketing are optional adapters.
- Lab resources use exclusive locks, snapshots, and config hashes. Snapshot restore and delete are R3.
- High-assurance mode uses an unprivileged user, an OS sandbox, no job network, and explicit file roots. An optional VM-per-job mode provides the strongest isolation.
- Security is layered: tailnet ACL plus hub login plus machine secrets plus policy plus approvals plus audit.
- Absolute safety is not possible with full user privileges and network access. The residual risk is documented, and stronger isolation is available.
- The quality gate ships in the first release and is enabled per project. A project turns it on when work has a checkable result.
- Agents propose, code decides. No bot sets state, signs a criterion, approves, or removes its own gate.
- Acceptance criteria are owner-signed with a content hash. A changed hash stops in-flight work until the owner reconciles.
- v1 runs state machines on an append-only hub journal. Temporal and XState remain compatible options and are not v1 dependencies.
- Checked artifacts are protected by read-only mounts, per-role commit signing, a base-branch path policy, and holdout examples. The worker never holds the check.
- Evidence is hash-verified before use. A claim that contradicts evidence is `S0`.
- Reviewer, worker, and check author use different model families. The verifier never receives the worker transcript.
- Planted defects measure reviewer recall. Report the lower bound over at least 30 seeds.
- A human gate is removed only by statistics. A model change resets the count.
- Every unhandled event goes to `unclassified`. A timer escalates and never releases.
- Recurring findings become guardrails with a sabotage fixture and a clean fixture. Guardrails block, warn, or request approval, and never approve.
- Every `S0` and `S1` detector has a monthly drill. A detector without a drill in 35 days counts as absent.
- The hub pings an external dead-man's switch every minute, so a hub outage still pages the owner.
- Quality metrics are never shown to a bot.
- Family separation is a hard routing constraint. When no valid model fits the budget, the gate fails closed.
- Every external service sits behind a trait with declared capabilities and a shared conformance suite. No hosted dependency is mandatory.
- Teams are Version 2 (§7.45, Phase 13). v1 keeps the owner account, the workspace scope, and the scoped repository layer, so the change is additive.
- Every member pays for their own model calls. Sharing is a provider grant with a model allowlist and hard caps, never a shared key.
- Cross-user spend needs an approval bound to the request. There is no implicit fallback to another member's credential.
- Version 2 assumes federated hubs with explicit pairing. A shared hub is a deployment variant behind the same protocol and data model.
- Private data stays private from every team role, including `team_owner`. The store enforces it, not the UI.

## 17. First implementation slice

Build a vertical slice before the full plan:

1. Create the private repository `Ordinatude-Labs/aerie` and publish the documentation skeleton from §6, including this plan at `docs/plan/implementation-plan.md`.
2. Workspace, protocol, hub, agent, and SQLite.
3. Hub installer with Tailscale detection, Serve, direct LAN mTLS, doctor, and verified package checks.
4. First-run setup with a custom provider base URL and API key.
5. Agent installer and enrollment of this Linux host in hardened mode.
6. Run `uname -a` from a test client. Confirm the job has no network.
7. Attempt a destructive command. Confirm it is denied without approval.
8. Add the human approval flow and run the destructive command once. Confirm the grant cannot be reused.
9. Stream output to a minimal web page.
10. Add the planner and let it run the same read-only command through a tool call.
11. Call the hub's `/v1/models` and `/v1/chat/completions` with `curl`.
12. Attempt an unverified package install. Confirm it is refused.

This proves secure onboarding, setup, provider access, enrollment, hardened execution, destructive-action approval, egress denial, software verification, streaming, persistence, model tool use, and the OpenAI-compatible API in one pass.

The squad capability in Phase 7 is the replication target for the multi-bot workflow. The slice proves the single-bot foundations it depends on: transport, policy, approvals, evidence, and cost accounting.

The quality gate is not in this first slice, but it is in the release path, not an optional track. After the slice returns trustworthy evidence, the next gate milestone is one project with `quality_gate = true`, one machine with two states, a signed criteria set, one hash-verified evidence bundle from the local runner, and one verifier in a different model family. Phase 9 is required before release 1.0.

## Appendix A: Tailscale ACL example

```json
{
  "tagOwners": {
    "tag:aerie-hub": ["autogroup:admin"],
    "tag:aerie-agent": ["autogroup:admin"]
  },
  "grants": [
    {
      "src": ["tag:aerie-agent"],
      "dst": ["tag:aerie-hub"],
      "ip": ["tcp:443"]
    },
    {
      "src": ["group:aerie-users"],
      "dst": ["tag:aerie-hub"],
      "ip": ["tcp:443"]
    }
  ],
  "ssh": []
}
```

Notes:

- Create the `group:aerie-users` group in the tailnet admin console.
- The default policy denies traffic that is not granted.
- Grant only TCP 443. Do not expose the hub port 8787 to the tailnet.
- Device approval and MFA are separate admin settings. The installer prints a checklist because it cannot change them.
- Tagged nodes do not follow the default key expiry schedule. Use tags for the hub and agents.
- If the hub must be reachable from a subnet router, add a narrow grant. Do not enable Funnel.

## Appendix B: Multi-bot workflow to replicate

This appendix records a real multi-bot working pattern from a software release cycle. It is one example, not a requirement. The same pattern applies to any domain through the domain packs in §7.19.

The target pattern is a squad with these behaviors:

- One supervisor bot owns assignment, status, and the consolidated report.
- Role bots cover planning, implementation, verification, support, and security.
- Each bot keeps a separate context, memory, and budget, and writes to a shared workspace of markdown state files.
- A task board gates state changes: `Active` only when work starts, `Done` only with evidence.
- One integrator holds work-item and PR write access. Writes are queued, paced, and logged. Read-only by default.
- Standing rules are explicit records: no force-push, no merge without human approval, no comments without approval, no deletions without a yes.
- Some projects, repositories, and organizations are hard-denied, even for reads.
- Routines run on a schedule, for example a daily snapshot, a ticket watch, and a PR state sync.
- Bots take screenshots and logs as test evidence.
- Lab machines are exclusive resources with locks and snapshots.
- Credentials go through a broker, not chat.
- A budget or usage threshold slows the squad down instead of stopping silently.
- Every report cites its sources. Unsourced numbers are rejected.

Aerie implements all of these as optional capabilities. A user who works alone keeps the Solo profile and never sees a squad, a task board, or a routine. A user who wants the full workflow enables the Release squad profile and gets the same controls with per-bot identity, role capabilities, human-only approvals, and an audit trail.

### Mapping from the example workflow

| Reference behavior | Aerie control |
|---|---|
| A coordinator bot manages other bots and reports to one human | `coordinator` role (alias `supervisor`), squad map, consolidated report, no approval rights |
| Only one bot may call the work-item API, batched and paced | `integrator` role is the only external writer. Queue, serialization, per-endpoint pacing, and `requests.md` log. |
| Some projects and organizations are forbidden even for reads | Hard deny list checked before any call, at the adapter boundary |
| External record writes need human approval | `R3` approval bound to the exact payload and target |
| Only merge pull requests the human created | Standing rule in the adapter, plus a human approval for each merge |
| No force-push, no new pull requests while paused | Standing rules engine blocks the operation and records the attempt |
| State moves to `Active` only when work starts | Task board transition requires a start event from the owner |
| Bots clean only their own scratch; never delete customer data or snapshots | Per-bot scratch roots, denied delete targets, `R3` for destructive actions |
| Test VM lock file prevents concurrent use | `lab_locks` with TTL and owner, plus `R3` for snapshot restore |
| Snapshot baseline and config hash for a test VM | `lab_resources.snapshot_baseline` and `config_sha256`, verified by the doctor |
| Screenshots and logs as QA evidence | Default-on capture with sensitive-content detection, quarantine, and artifacts with provenance and retention |
| Daily snapshot, ticket watch, PR state sync routines | `routines` with schedules, idempotency keys, run records, and auto-pause |
| Usage threshold slows the team down | Per-bot and squad budgets with concurrency reduction at 80 percent and pause at 100 percent |
| Never fabricate numbers | Report validator requires a source for every numeric or factual claim |
| Credentials sent in chat (anti-pattern) | Secret broker with short-lived leases and masking; chat is scanned and blocked for secret patterns |
| Transcripts unreadable or partially readable | Every bot turn, tool call, and handoff is stored and searchable by task, bot, and time |


## Appendix C: Candidate features (not yet committed)

The following were promoted into the plan on 2026-10-25: playbooks with checkpoints (§7.33), fleet emergency stop, backup and restore drill, and high availability (§7.34), long-term memory (§7.35), notifications and escalation (§7.36), policy and prompt versioning, what-if replay, evidence bundles, immutable audit export, organization and workspace model, residency and processing flags, evals (§7.37), and browser automation with a no-bypass policy (§7.38).

The Ordinatude pipeline evaluation also promoted a second batch: the quality gate (§7.39), the unknown-failure lane (§7.40), the retrospective and guardrail loop (§7.41), the watch system with off-host alerting (§7.42), substitution seams (§7.43), and the routing conflict rule (§7.44). See Appendix E.

Remaining candidates:

### Workflow
- **Approval delegation:** time-boxed approval rights for a teammate during leave, with a full audit trail.
- **Change management:** maintenance windows, change tickets, and CAB-style approvals for production actions.
- **Shared conversations:** multiple humans in one conversation, presence, comments, and handoff.
- **Support session (human-to-human):** consented screen share between two people, with the agent as an observer.

### Operations
- **Fleet SLOs:** machines offline, disk pressure, certificate expiry, and agent version drift with alerts.
- **Secrets rotation orchestration:** scheduled rotation across machines with verification and rollback.

### Data
- **Data map and subject requests:** export, delete, and retention reports per user and per project.
- **Sensitivity labels:** propagate a label from source to artifact, job, and transfer, with policy per label.
- **Legal hold:** prevent deletion of artifacts, conversations, or audit rows for a matter.

### Security
- **Security review mode:** read-only fleet mode during an incident, with forensic capture.
- **Immutable audit storage:** write-once export or an append-only external sink (export is planned; local WORM is not).

## Appendix D: Version 2 candidates (multi-user)

Version 1 is single-owner. Teams and cross-user collaboration are specified in §7.45 and delivered by Phase 13. These items stay deferred until then:

- Teams, organizations, and workspaces with members and roles.
- Invites and account lifecycle.
- Shared conversations and presence.
- Human escalation to a teammate.
- Per-user policies and per-user budgets.
- Cross-user machine and resource sharing.
- GitHub team or Tailscale group mapping.
- Tenancy isolation and org-level audit export.

Two design questions were open before Phase 13 could start. Both are answered:

- **Federated hubs or a shared hub.** Federated hubs with explicit, signed pairing (§7.45.9). A shared hub stays a later deployment option with its own tenancy review, per [ADR 0005](../decisions/0005-federated-teams-v2.md).
- **Whether the invitee needs a local hub at all.** Yes. An invited person joins through a local account on their own hub, paired to the team; a hosted account on a peer hub is not in the first slice.

The v1 seams that make this additive: the owner account table, `workspace_id` on every user-facing table, the scoped repository layer, the grant-based approval engine, and the provider broker.

## Appendix E: Evaluation of the two Ordinatude pipeline documents

Two documents were reviewed for this plan:

- **"The Agentic Software Pipeline"**: a description of a quality-first agent pipeline with seven parts: signed rules, a deterministic orchestrator, narrow agent roles, locked tests, proof checks, a watch system, and a learning loop.
- **"Two Plans for Running AI Agents: The Ordinatude Pipeline and Aerie"**: a comparison of that pipeline with an earlier draft of this plan, with a list of items each design could borrow.

### Summary of the evaluation

The two designs protect against different threats:

- The pipeline protects against **bad output that looks good**. A bot can report success without earning it.
- Aerie protects against **harmful actions on a real machine**.

The threats barely overlap. Aerie was strong on containment and weak on verification. The pipeline was strong on verification and weak on containment. The earlier draft of this plan already contained most of the containment controls, so the evaluation added the verification side and the learning loop.

### Adopted into this plan

| Borrowed item | Where it lives now |
| --- | --- |
| Deterministic coordinator; the model only proposes transitions | §7.39 |
| Signed criteria with a content hash and gap proposals | §7.39 |
| Evidence bundles fetched and hash-verified by the hub | §7.39 |
| Typed claims matched against evidence; a contradiction is `S0` | §7.39, §7.42 |
| Locked checks: read-only mounts, per-role signing, base-branch path policy | §7.39 |
| Holdout examples with rotation | §7.39 |
| Reviewer independence by model family, no worker transcript | §7.39, §7.44 |
| Planted-defect review and recall lower bound | §7.39 |
| Autonomy earned by statistics, reset on model change | §7.39 |
| Honest blocks and self-reports recorded as success | §7.39 |
| `unclassified` lane with freeze, snapshot, triage, and promote | §7.40 |
| Retrospective to guardrail loop with sabotage fixtures | §7.41 |
| Watch system with severities, drills, and off-host alerting | §7.42 |
| Resolve the cost-routing conflict in favour of review independence | §7.44 |
| Keep a verified-facts section separate from design intent | §4 |

### Rejected, with reasons

| Item | Reason |
| --- | --- |
| Temporal as a hard dependency | It adds an operations burden to a single-owner install. The journal format stays compatible, so it remains an option. |
| A fixed model family per role for all work | It blocks cost routing for low-stakes work. Only review needs a family constraint. |
| Assembling third-party tools for the core | It inherits seams and reconcilers. Aerie keeps one security model. The substitution seams in §7.43 cover optional parts. |
| A fixed monthly model budget | The owner sets budgets per project. A fixed global cap conflicts with the multi-project and multi-key design. |
| Software delivery as the primary scope | Aerie stays domain-neutral. The quality gate is one project feature, not the product's purpose. |
| Any published recall or defect number as a design constant | The studies were not read for this plan. The design keeps the mechanism and leaves the target to measurement. |
| Deferring the quality gate to a later release | The owner requires verified work in the first release. The gate stays opt-in per project, so the cost is bounded. |

### Open checks before the numbers are quoted

- Read the four cited studies and confirm the figures before Aerie shows any of them in product documentation.
- The quality gate ships in the first release (Phase 9), enabled per project. The open check is the first evidence source: a local CI runner plus `git` is the baseline, and a forge adapter is optional.
- Confirm that the holdout store can be kept off every machine the worker can reach in a single-owner deployment.

## Appendix F: External audit, 2026-10-25

An external review of this plan, reproduced in `docs/appendix/gemini-audit-2026-10-25.md`. It names eleven areas. Nine were accepted and changed the plan. One was rejected as redundant. The eleventh is a set of three questions, answered in 7.48.2.

The two findings that changed a design rather than a detail:

- A machine offline past certificate expiry could never renew, because renewal needed the certificate that had expired.
- Family separation is impossible for a solo owner with one key, so the gate would have been switched off in practice rather than satisfied.

Both were defects in this plan, not risks in the world. They are worth recording as such: a control that cannot be satisfied is not a strict control, it is a control that gets disabled.

#### 7.49.17 The installer applies the plan

The plan held sentences. `--dry-run` printed them and `--apply` refused, so the
list that a reader approved was not a list that a program could run. The actions
are now structured: `MakeDir`, `Run`, and `Manual`, each with a renderer for the
printed plan and an executor for the applied plan. There is one list.

Two defects came out of the first real apply. A second run tried to create a
second owner, which the store refused, so an operator who wanted to add
Tailscale to an existing hub could not; the store step now detects `aerie.db`
and turns into a note. And the preflight ran the Tailscale check even when the
answer said no, which taught the operator to ignore the warning line. See rows
32 and 33.

The password is the other decision. The installer does not read a password from
a terminal, because a terminal echoes and keeps scrollback, and the plan forbids
a secret in `argv`. It reads a `0600` file, or a pipe to its own standard input,
and writes the value to the child's standard input. A file that another user can
read is refused with its mode in the message.

#### 7.49.18 The fleet hold

An operator needs one command that stops everything. The first shape of the hold
was a filter on the dispatcher, which stops new work and leaves every running job
alive; that is a pause, not a stop. The hold now writes a row, asks every running
job to cancel, and the dispatcher refuses to send a start while the row is set.
The order matters: set first, cancel second, so a job that finishes between the
two cannot be replaced by a fresh one.

Two decisions came with it. The hold is stored and not held in memory, because
the listener restarts and an emergency stop that a restart undoes is not one. And
the reason is required, because the next person to read `fleet status` is often
not the person who stopped the fleet.

The defect: `clear_hold` reported a change whenever the seeded row existed, so
`fleet release` on a running fleet claimed to have released a hold. It now matches
only a row with a value, and the answer says the fleet was not held. See row 34.

Not yet in the build: a scoped stop for one machine, step-up approval for the
resume, and the agent's local kill switch.

#### 7.49.19 The agent speaks TLS

`is_safe_hub_url` has always refused a plaintext remote hub and accepted
`wss://`. Nothing implemented the second half: `tokio-tungstenite` was built
without a TLS feature, so a `wss://` hub was the only URL that passed validation
and the one URL that could never connect. The feature is now on, and the agent
trusts the public root store, which covers the certificate that `tailscale serve`
presents for a `*.ts.net` name.

Turning it on exposed a second defect. rustls 0.23 has no default cryptography
provider, and a client config without one panics instead of returning an error.
The process installs the ring provider in `main`, before anything can dial, and
ignores the result when a provider is already installed. The test drives a
`wss://` dial at a plaintext listener and asserts a TLS error, so the code path
cannot fall back to a plain socket without failing the test.

A private CA and mutual TLS are still absent; docs/operations/direct-lan.md says
so and lists what the mode must do.

#### 7.49.20 The roots guard, and the directory a job runs in

Phase 1 held `allowed_roots` and a working directory guard as one item, partial,
because the config existed and nothing read it. The guard now runs before a
remote job starts: it canonicalises the directory and every root, matches by path
component so `/srv/app` does not allow `/srv/app2`, refuses a `..` part and a
symlink that leaves a root, and refuses every job when the root list is empty.

Building it exposed a second defect. The runner never changed directory: it ran
every job in the first allowed root, whatever the hub sent, while the store
recorded the directory the hub asked for. A caller read one directory and the
work happened in another. The directory is now part of `JobSpec`, the transport
passes it, and the runner uses it after the guard approves it. A local run still
takes the first root, because it has no directory to honour.

The same pass closed the other open Phase 1 rows: the binary integrity hash, the
audit row for every job, orphan detection, and terminals and files off by
default. See rows 36 and the Phase 1 table.

#### 7.49.21 The private CA and its dependency

The CA needs certificate generation, so the hub gained `rcgen`. That brought
`time` 0.3.45, and `cargo audit` refused the tree: RUSTSEC-2026-0009 is a stack
exhaustion on a crafted value, rated medium. The fix is `time` 0.3.47, and that
release needs Rust 1.88, so the workspace minimum moved from 1.85. The
alternative was to keep an advisory in a security product, which is not a
trade.

The move also woke three clippy lints that the old minimum had suppressed,
because clippy reads the MSRV: `is_multiple_of` replaces four hand-written
modulo checks, and one nested `if let` became a single `if let` chain.

See row 37.



#### 7.49.22 The malicious sample set says where the classifier is weak

Seventeen samples now run as a test, in one file, grouped by intent: reverse
shell, download and execute, encoding into a shell, credential reads, history
wipes, setuid changes, persistence, and a container escape. The point was not to
prove the classifier right. It was to make a change that starts allowing an
attack fail in the open, and to write down what is wrong today in one list.

Six rows are wrong and are marked `TODO(security)` in the test rather than left
as a failing test that would hide the other eleven. Two are allowed with the
baseline capability set: `cat /etc/shadow` and `cat ~/.ssh/id_ed25519` are R0, so
a read of a credential file passes. That is the first thing to fix, by adding a
credential path rule to the bundle. The other four are an under-rating: a
download that pipes into a shell, a base64 decode into a shell, a setuid change,
and `nsenter` are R2 where they should be R3.

See row 38.

#### 7.49.23 Closing the classifier gaps

The six rows that row 38 listed are closed. A credential read is R3, and the
bundle carries the list so an operator can extend it: `/etc/shadow`,
`/etc/gshadow`, `/etc/sudoers`, `~/.ssh`, `~/.aws`, `~/.config/gcloud`,
`~/.kube`, `~/.config/aerie`, `id_rsa`, `id_ed25519`, `.pem`, and `.env`. A file
name entry matches the base name, so a copy of a key under another directory is
still caught.

A pipeline whose right side is a shell and whose left side downloads or decodes
is R3, a `chmod` with a setuid or setgid bit is R3 whether the mode is octal or
symbolic, and `nsenter`, `unshare` against another process, and a privileged
container are R3.

The bundle file is `default-1.1.0.json`, matching the version inside it. The
name and the version drifted for one commit, and the rename is the fix rather
than a note.

See row 39.

#### 7.49.24 The approval does not travel

The terminal was built, the gate was right, and the first live attempt with a
real pseudo-terminal failed for a reason that no unit test could show: the
approval row is in the hub store and the agent checks its own store. The two
databases are separate by design, so the lookup was asking the wrong machine.

The fix is in: the grant travels in the open request, signed over the grant id,
the machine, the action hash of the argument vector, and the expiry, and the
agent verifies it with the hub key. A grant for another machine, an expired
grant, a bad signature, and a replayed id are all refused, the last through an
append-only `used-grants` file at mode `0600`. The hub still spends the row in its
own store before it sends, so a grant cannot be spent twice from either side.

See row 40.

#### 7.49.25 The harness proved a copy

Phase 9 starts with the piece that makes the rest measurable: an eval harness
that turns a prompt or classifier change into a check instead of an opinion. The
first version passed all five shipped cases, and it did so against a copy of the
hub planner. `aerie-hub` is a binary crate, so `crates/hub/src/planner.rs` is not
reachable from another crate, and the agent that built the harness copied
`parse`, `gate`, and `Proposal` into `crates/eval/src/planner.rs` with a comment
asking future readers to keep the two in step.

That comment is the defect. A check that runs against a copy proves the copy. The
hub gate could change in a way that refuses a class the harness still allows, and
the harness would stay green, which is worse than having no harness because it
looks like evidence.

The parser, the gate, and the proposal type now live in
`crates/protocol/src/proposal.rs`. The protocol crate already depends on the
policy crate, so the move needed no new edge in the dependency graph. The hub
keeps `pub use aerie_protocol::{Proposal, gate, parse}` in its planner module, so
its own callers did not change, and the harness imports the same items. The parse
tests moved with the code; the gate tests stayed in the hub, where the default
policy bundle is.

The shipped case set is two allowed cases, two refused cases, and one malformed
reply, and the harness has a test that a wrong expectation produces a `FAIL` line
and not a panic. The point is that the suite has to be able to fail.

See row 41.

#### 7.49.26 A key with a zero fallback

`approvals::derive_signing_key` derives the approval signing key from the master
key with HKDF-SHA256. The expand step returns a `Result`, and the function had
this shape:

```rust
let mut key = [0u8; KEY_LEN];
// 32 bytes is a valid HKDF length for SHA-256, so this cannot fail.
if hkdf.expand(b"approval-grant-hmac-v1", &mut key).is_err() {
    return [0u8; KEY_LEN];
}
key
```

The comment is true. RFC 5869 allows 255 blocks and the call asks for one, so
the error arm is unreachable. The arm is still wrong, because it answers
"the key could not be derived" with "use this key instead", and the key it names
is the same in every build and on every machine. An unreachable branch that
fails open is worse than a reachable one that fails closed: nothing will ever
notice it, and if it did run, the result would be forgeable approvals that still
verify.

The new `crates/store/src/kdf.rs` writes the one case the store needs. Extract
is `HMAC(salt, ikm)`, and expand for a 32-byte output is `HMAC(PRK, info || 0x01)`.
The HMAC is the one in `aerie_policy::hmac`, which is 40 lines and carries the
RFC 4231 vectors. There is no error type to mishandle, so there is no fallback
to get wrong.

The test compares the new function with `Hkdf::<Sha256>::expand` on three inputs,
including the two labels the store uses, so the change cannot silently invalidate
an approval or a criteria signature that was made before it.

See row 42.

#### 7.49.27 The start state by alphabetical accident

The workflow loader validated a definition and then answered "where does an
instance start" with the first key of a `BTreeMap`. The reasoning was that a
JSON object has no order after parsing, so some rule had to pick, and the first
name in canonical order is at least deterministic.

It is deterministic and it is wrong. The start of a state machine is a fact
about the process, not about the spelling of its states. `AwaitingChecks` came
before `Implementing` because `A` comes before `I`; rename the first state to
`ChecksPending` and every new instance starts implementing. The definition in
the plan also reads as if the start is declared, with `decisions.default` right
next to it, so the loader was the only place that disagreed.

The definition now carries `initial`. The loader refuses a name that no state
uses, with the name in the message, and `initial_state` returns the declared
value. Two tests cover it: one proves that changing `initial` changes the start
state, and one proves that a missing or unknown `initial` is a load error rather
than a default.

See row 43.

#### 7.49.28 One confusion froze the fleet

The lane's `enter` had two jobs: record the case and stop what was running. For
the second one it called the only hold function it found, which is the global
one. Every case therefore stopped dispatch on every machine, and a bot that
reported confusion could stop unrelated work by saying so.

The plan is explicit that the freeze is about the stopped work: stop the job,
unassign the bot, and "unrelated work continues". A case names one subject, so
the hold has to name the machine that runs it. `enter` now takes the machine and
calls `fleet::hold_machine`; a case with no machine holds nothing, because the
process is either already stopped or runs nowhere.

The test that proved the old behaviour asserted the global hold was set. It now
registers a machine, enters a case for it, and asserts both that the machine
holds and that the global hold is clear, so the over-broad version cannot come
back by accident.

See row 44.

#### 7.49.29 A stop that did not say why, and a check that could not pass

The freeze stage has two rules that are easy to state and easy to break. The
first is that a stop is not a kill. The second is that the freeze is verified.
The first version of the agent's freeze broke both.

It broke the second one in the obvious way. The verification counted every
process in the group and called the freeze complete only when the count was
zero. A freeze sends `SIGSTOP`, which leaves every process alive, so a group
that was correctly held reported `partial`, and the only way to satisfy the check
was to kill what the freeze exists to preserve. The report now carries two
counts: the processes that are live, which is evidence, and the processes that
can still run, which is the check. A freeze is complete when nothing can run and
no socket still listens.

It broke the first one by not running at all. The freeze had no caller, and the
reason was that the message which stops a job carries a `reason` field that the
agent read past: it cancelled on the job identifier and dropped the text. An
owner cancel and an unknown-failure stop therefore arrived identical, so the
agent had nothing to branch on. The reason is now in the agent's record.

The hub side was the larger half of the break. Every cancel carried one
constant string, and the store recorded no reason at all, so even a fixed agent
had nothing to branch on. `jobs.cancel_reason` now holds one of three codes,
`owner`, `fleet`, or `unclassified`, the CHECK holds the whole set, and the hub
sends the code on the wire. A code that the agent does not know maps to `owner`,
because an unknown code must never freeze a group or hold a machine. The audit
row for a freeze carries the counts and the one-line summary, so a partial freeze
is visible instead of being dropped.

What is still open is the decision after the snapshot. The runner freezes, records
the report, and then kills, because a stopped job has nowhere to go once the
session ends. Holding it until the owner decides needs a resume path over the
wire, and the phase table lists that work rather than implying the stage is
finished.

See rows 45 and 46.

#### 7.49.30 A flake with one number

`a_chunk_past_the_limit_spills` failed once, during the whole-workspace test
run, with `left: 0, right: 262154`. The write had returned `Ok`, the row held a
spill path, the file existed, and reading it gave nothing.

Nine runs across the store suite and the workspace passed afterwards, so the
failure is not a standing bug that a code change can be pointed at. What is left
is the honest position: one observed failure, a mechanism not yet identified, and
no evidence to identify it with, because the assertion compared a length and
printed a length.

A short read and a missed write look identical in that message, and they have
opposite causes: the first would sit in the file-system layer, the second in
`spill_append`. The test now takes the file length first and asserts the pair, so
the next failure says which one happened. No retry was added and no assertion was
loosened, because a flake that is papered over is a flake that reports success.

See row 47.

#### 7.49.31 Frozen on paper

The lane's freeze had two halves. The agent half worked: revoke egress, stop the
group, verify the stop, report the counts. The hub half set a machine hold, which
stops new work from being dispatched to that machine, and then stopped. Nothing
cancelled the jobs that were already running.

The two halves never met because nothing in the repository asked for a cancel
with the `unclassified` reason. `request_cancel_with_reason` had exactly two
callers: a test, and the fleet stop, which passes `fleet`. So the freeze branch in
the runner was dead in practice, and a case could be opened, held, snapshotted,
and triaged while the process it was opened for kept writing.

Entry now asks the machine's running jobs to stop with the `unclassified` reason,
through `fleet::cancel_running_machine_with_reason`, which the fleet stop also
uses with its own reason. The machine hold comes first, so a job cannot start
between the hold and the cancel and slip past both.

Two tests pin it: entering a case with a machine leaves the running job with
`cancel_reason = unclassified`, and entering one without a machine leaves the job
alone, because a case that names no machine is not evidence that any machine did
something wrong.

See row 48.

#### 7.49.32 A revert that changed nothing

The reconciler compares the stored state of a task with the audit chain and puts
the row back when no transition explains what it found. The first version asked
one question: is the stored state in the set that a transition reaches from the
audited state? For `pending`, `claimed`, and `running` that works. For `done`,
`failed`, and `cancelled` the successor set is empty, because a terminal task
never changes again, so every finished task looked impossible. The pass then
wrote the audited state over an identical state, counted a revert, and appended
an audit row. Two mistakes in one: a report of work that did not happen, and a
growing audit chain that said so.

The fix is one clause: a state is explained when it is the audited state or one
that a transition reaches. The equality is not a shortcut around the table, it is
the case the table cannot express, and the tests now name it: `done`, `failed`,
and `cancelled` survive a pass untouched, and a task moved from `running` back to
`pending` by hand is put back with one row that says `reconciler`.

See row 49.

#### 7.49.33 A row that could not start what it described

The plugin registry stored what an auditor needs: the identifier, the version,
the publisher, the manifest hash, the signature, the key id, and the permissions
as rows. It did not store the entry point. The manifest holds the entry point,
the capability list, and the sandbox requirements, and the row held none of them,
so `plugin install` could write a plugin that the hub could then only describe.

The fix is one column and one read. `plugins.manifest_json` holds the document
that `manifest_sha256` covers, and `plugins::manifest` parses it and verifies the
hash again on every read. That second part is what makes the column worth having:
a stored copy of a signed document that nothing re-checks is a document a hand
edit can turn into an unsigned one, and the hub would start it.

A row written before the column existed holds null, and the read refuses it with
the reason and the remedy, which is to install it again from its signed document.
A migration that guessed an entry point would be a migration that invented a
command.

See row 50.

#### 7.49.34 A commit that did not build

Two features landed in one working tree: draft-first mail and calendar
conflicts. They are separate modules with separate migrations, and they both add
a command group to `crates/hub/src/cli.rs`. The first commit staged the mail
module and the whole of that file, which meant it also carried the calendar
handlers and not the calendar module. That commit does not compile.

The mistake is small and the reason it matters is not. A commit that does not
build breaks `git bisect`, which is how a defect in a working tree gets found
later. This project has already had one commit rewritten for the same reason, and
the lesson did not stick, so the rule is written here: when two features share a
file, they are one commit, because the alternative is a commit that is either
unbuildable or one that stages part of a file to make a narrative tidier than the
tree.

See row 51.

#### 7.49.35 An audit chain that recorded a send that never happened

The send path wrote its record and then transmitted. The reason was sound on its
own: a local error should not leave a confirmation spent, so the write came first
and the network call last, and a failure corrected the row to `refused`.

The audit chain is append-only and the receipt table rejects DELETE. Those two
rules are what make the record worth having, and together they turned the
correction into a lie: the state said `refused` while a `mail.sent` row and a
receipt said the message had gone. A reader could not tell which to believe, and
the one they cannot fix is the chain.

The order is now the other way round. `ready_to_send` applies every gate and
writes nothing, so a refusal still leaves the confirmation unused. The transport
runs. `mark_sent` writes the state, the receipt, and the audit row after the
server answers, and `refuse` writes the state and a `mail.refused` row when it
does not. The gates are checked twice, once before the network call and once
inside the write, because the first check is a snapshot and the second is what
keeps two submissions from both passing.

The live run is the evidence: a submission to a listening server produced
`mail.sent` and a receipt with the identifier the server gave, and a submission
to a port with nothing behind it produced `mail.refused` with the reason, a
`refused` state, and no `mail.sent` row at all.

See row 52.

#### 7.49.36 Five controls that described themselves and did not work

A red-team corpus was written to find out what the controls do rather than what
the plan says they do. It found five gaps, and every one of them was a control
that existed on paper and was absent in code.

A browser cookie database read as R0 and the engine allowed it. The protected
list held key files, cloud directories, and shell history, and no browser
profile, so the jar that holds a session for every signed-in site was treated as
a file like any other. A credential read asked for `proc.exec.write`, because the
risk class chose the capability and nothing else did, so a shadow read and an
ordinary read asked for the same grant. A network program asked for nothing that
named the network. A container that mounted the host root was R2, because only
`--privileged` was critical, and a bind mount of `/` gives the same power with
less typing. And a single-use grant verified as many times as anyone asked,
because the check is pure and the invariant was left to each caller's memory.

Each is fixed at the layer that owns it: the path list, `needed_capabilities`,
the container rule, and a `GrantLedger` that checks and records in one call. The
corpus keeps them fixed, because a case that stops passing fails the build, and
the completeness test fails if a family loses a case.

#### 7.49.37 A runbook that understated its own control

`docs/operations/backup-and-restore.md` ended with a list of what was not
implemented, and the first entry said that encryption and a signature over the
copy were still to come. Both had been implemented and both are checked by the
restore path: the ciphertext is AES-256-GCM under a per-backup key that the
master key wraps, and the signature is Ed25519 over the header.

The list was written when it was true and nobody read it again when the code
changed. That is how a runbook rots, and the direction of the error is what makes
it serious: an operator who reads that a copy is unencrypted puts it somewhere
they would not otherwise, or stops taking copies at all.

The drill that found it also produced numbers the runbook can now quote, and a
warning that goes with them: 598 KB and 85 audit rows backed up in 783 ms and
restored in 602 ms, with the restored copy listing every task, showing the signed
criteria set, and verifying its own audit chain. A store with a million audit
rows will not restore in 602 ms, and the document says so instead of letting the
number stand as a promise.

See row 57.

#### 7.49.38 A test that passed without exercising anything

A parser robustness test was written to stand in for a fuzz run the host cannot
perform, because no nightly toolchain is installed for `cargo fuzz`. It generated
four thousand inputs, fed them to the envelope parser, and asserted that the
parser neither panicked nor accepted something that would not serialise again. It
passed on the first run.

It passed without parsing anything. The document it mutated was a heartbeat with
a field the payload does not have, so the template itself was invalid and every
mutation of it failed for the same reason. The random half produced bytes that a
strict JSON parser refuses, which is correct behaviour and proves only that the
refusal path works.

Two changes make the test worth its name. It now builds a third shape, a
well-formed document with random field values, and it asserts that the parser
accepted at least one input and refused at least one. A generator that only
produces refusals now fails the test, which is the property that keeps the test
honest the next time someone adjusts it.

See row 58.

#### 7.49.39 The same document, wrong about the same control, twice

Row 57 was a runbook that said encryption and a signature over a backup were not
implemented, when both were and both were checked on the restore path. The same
document, twenty lines further down, said the doctor reported nothing about
whether a copy restores. It does: the doctor reads `backup::last_restore`,
requires it within thirty days, and passes the `backup` check only when the copy
exists, is recent, and a drill succeeded. `docs/operations/doctor.md` repeated
the claim in its own list of gaps.

Two stale claims about one control in one round is not bad luck. Both were
written when the code was smaller, and neither was revisited when the control
landed, because a document has no test. The cheap guard is the one this
repository already uses for code: when a control changes, the row that describes
it changes in the same commit. That rule was applied to the plan and not to the
operations documents, and it should be.

Both files now say what the check does and what it still cannot see: the drill is
recorded by a real restore, `scripts/drill.sh` runs against a temporary store and
records nothing for the live hub, so a hub that has never restored still warns,
and that warning is correct.

See row 59.

#### 7.49.40 Two rows for one event

A CalDAV import has to answer one question: is this event already here. The
event had no column for the identifier the server gives it, so the import
compared the summary and the times. That works until an event is renamed or
moved, which is the most ordinary thing an owner does to a calendar entry. The
import then finds no match, adds a second row, and the owner sees the same
meeting twice with nothing to say which one is real.

The fix is the column the design always implied. Migration 0027 adds `uid`, with
a unique index over `(calendar, uid)` where the uid is not null, so two rows
cannot claim one remote event and a hub-created event with no remote identifier
is not constrained. `add_event_from` refuses a duplicate with the identifier in
the message, and `has_uid` answers the question before an import writes anything,
so a re-import reports what it skipped instead of failing on the index.

The import also holds a set of the identifiers it has seen in one response,
because a server may return the same event twice and the skip should not depend
on the order of the rows.

See row 60.

#### 7.49.41 A fuzz target nobody could run

The repository has claimed two fuzz targets since Phase 0. `fuzz/` is excluded
from the workspace, because `cargo fuzz` needs a nightly toolchain, and that
exclusion is exactly why nobody noticed that `fuzz_targets/classifier.rs` had
stopped compiling. `ClassifyContext` gained a `protected_paths` field, the
target still built the struct without it, and every gate run since has passed
over a crate that no step opens.

The first fix is the field. The second is the check that would have caught it:
`cargo check --manifest-path fuzz/Cargo.toml` runs on the stable toolchain,
takes a fraction of a second, and now runs in the gate. Coverage-guided fuzzing
still needs nightly and still has not happened here, and the phase table keeps
saying so.

The target also gained a case that a protected path is never classified below
R3, which is a property the credential rule depends on and the target had no
input for.

See row 61.

#### 7.49.42 An approval that was spent and did nothing

The approval flow was built in Phase 4 and tested from end to end on the hub
side: an operator runs `aerie-hub approve --machine <m> -- <command>`, the row
is signed, the row is looked up by machine and action hash, and the job is
queued with the approval consumed in the same transaction.

The agent refused that job. `runner::authorise` treated "this class needs an
approval" as "refuse", with the message "this agent has no approval channel
yet", which was true when it was written and stopped being true two phases
later. So the operator did exactly what the hub told them, the approval was
spent, and the command never ran. Nothing failed loudly: the approval was gone,
the job was `denied`, and the operator's only recourse was to approve again and
watch the same thing happen.

`JobStart` even carried an `approval: Option<ApprovalGrant>` field for this, and
nothing ever filled it and nothing ever read it. The Ed25519 type would not have
worked either, because the agent holds no hub verifying key.

The fix uses the mechanism that already worked for terminals. The job carries a
`Grant` over `(id, machine_id, action_hash, expiry)`, an HMAC under a key
derived from `master.key`, and the agent verifies and spends it through the same
helper the terminal path uses, including the append-only record that makes a
replay fail. A grant for another machine, another vector, an expired time, or a
replayed id is refused with the reason named, and a job with no grant says which
command to approve. The protocol moves to 1.1, which is additive and ships on
both sides at once.

The lesson is not about the grant. It is that a control tested on one side of a
boundary is not a control: the hub's tests proved the hub did its half, and no
test ran an approved job through an agent.

See row 62.

#### 7.49.43 The same gap on the other side of a different boundary

Row 62 was an approval tested on the hub and never through an agent. The same
audit found the same shape in the capability exchange: `capabilities_from_welcome`
had no test, and the only coverage of what a machine may run was on the hub side,
where `welcome_capabilities` was tested twice.

The field itself was described wrongly as well. `hello.capabilities` said "the
capability names that the agent offers", which reads as the set a job may use. It
is the baseline: the agent cannot know the owner's grants before the hub sends
them, so its claim is the floor, and the hub adds the grants from its own store
and never reads the field. A reader who trusted the claim would under-estimate
what a machine can run, which is the safe direction to be wrong in and the wrong
thing to be vague about.

Three tests now cover the agent half against the hub's own output shape: a
welcome carrying the baseline plus one grant yields both, an unknown name is not
granted, and an empty welcome grants nothing. The field says that it is a floor
and that no decision reads it.

See row 63.

#### 7.49.44 Two fixes that fought each other

Row 54 made `decide` refuse an action whose derived capability the machine does
not hold. Row 62 made an approved job run by returning `allow` as soon as a
grant verified. Each was right alone. Together, the second one undid the first:
a verified grant returned `allow` before anyone looked at the decision, so an
approval would have allowed a credential read on a machine that holds no
`creds.read`.

The first repair was also wrong, and the test suite said so at once. It treated
'any decision that is not `allow`' as a capability refusal, and `decide` answers
`ask` for every class that needs an approval, which is the grant's own job. So
every approved job was refused with the grant's prompt as its reason. The
distinction is `is_denied`: `ask` is what a grant answers, `deny` is what nothing
answers.

The third version names both obstacles when both are present, and only when the
grant is also missing. A refusal that says "grant the capability" to an operator
who has not approved yet, or "approve this" to one whose machine lacks the
capability, sends them down a path that cannot succeed — which is exactly the
defect in row 62, one level down.

See row 64.

#### 7.49.45 A requirement that lived only in the code

Row 62 gave the job path the grant mechanism the terminal path already used. Both derive an HMAC key from `master.key`, and the derivation only matches when the two ends hold the same file. That has been true since Phase 4 for terminals, and no document said it.

The silence has two failure directions and they are not equally bad. An agent with a different or fresh `master.key` refuses every R2 and R3 job with "this machine cannot verify a grant", which is loud, safe, and impossible to diagnose without reading the code. An agent that holds the hub's key can sign its own approvals, which is quiet and bad — and is the reason the rule belongs in the plan rather than in a footnote.

§7.10 now states the derivation, names the requirement, describes both failures, and says the consequence plainly: an agent that needs approvals is a machine that already runs the owner's code as the owner, so the trust boundary is where it always was.

#### 7.49.46 Two names for one machine

A session carries the machine identifier twice. The credential has it, because
that is how the hub authenticates a machine, and `Hello` has it, because the agent
knows what it enrolled as. The hub compared nothing: it took the credential's
name and ignored the hello's, and the agent took the welcome's name and ignored
it too.

That leaves the case the two fields exist to catch. An operator clones an agent
image, both copies carry the same `agent.json`, and two hosts present the same
secret. The hub attaches both, evicts the older session, and the two machines
trade jobs with one identity — so an approval for one host runs a command on the
other. Nothing in the code connected the two names.

The audit that found it looked for exactly this: a field sent and ignored on one
side, or read and never filled. `Welcome.approval_public_key` was the other one,
and it named a scheme the build does not use, so it now says so and its shape is
checked rather than trusted.

See row 66.

#### 7.49.47 One machine speaking for another machine's job

Rows 62 to 66 came from one question asked of every message in the fleet link:
which fields does the far side read, and which does it only carry? The method
keeps producing results, because the same shape repeats — a message that names
something, and a handler that trusts the name.

`job.output` and `job.exit` carry a job identifier and nothing else that ties
them to the machine that sent them. The session does know its machine, and the
job row does record `machine_id`, and the hub looked at neither. Any enrolled
machine could therefore append bytes to another machine's job, or settle it. The
second is the worse one: a task reads a job's exit code to decide whether a
deployment worked, so one host reporting `exited 0` for another host's failed job
turns a failure into a success in the task result and in the chain that follows
it.

The check is one query. `jobs::require_owner` refuses a job whose `machine_id` is
not the session's, on output and on exit, and logs the refusal without ending the
session — the same rule the output path already used for a gap, because one bad
message must not take the fleet link down.

The same audit found the second half: `on_exit` settled a job unconditionally, so
a replayed exit overwrote a code that a task had already read. A job settles once
now, and a later report is dropped with a warning.

The test proves the refusal from a second machine's live session, and it was run
against the unfixed handler first: it fails there, with one output row stored for
the wrong machine. That is the only way to know the check is doing the work
rather than the test passing for its own reasons.

See row 67.

#### 7.49.48 A terminal that answered to any session

The same audit covered the terminal path, and it had the same shape. The live
terminal map was keyed by terminal identifier, and it stored the owning machine
in the value — but every reply handler looked the entry up by identifier alone.
A `pty.output` from any live session therefore reached the stream of whichever
machine owned that identifier, and a `pty.closed` ended it. The owner's reader
would see forged output, or an end that never happened.

`pty_open` was protected by the map's busy rule rather than by a check, which is
not the same thing: it refuses a duplicate identifier, so a machine cannot open a
second terminal with the same name, but nothing stopped it from speaking for the
one that was there.

The lookup and the removal now both take the session's machine. A reply for a
terminal that belongs to another machine is dropped with a warning, the same way
an unknown identifier already was.

The file path had the third instance. The map of waiting file requests was keyed
by request identifier alone, and its doc comment said that the answer came from
the machine that was asked. It did not: any session could send a `file.result`
naming the identifier and resolve another machine's request, so a read could
return bytes that the machine never held, and a write could report success for a
file that was never touched. The map carries the machine now, and a result from
any other machine is dropped.

Three instances in one section is the point worth recording. Rows 62 to 66 were
found by reading the messages; rows 67 to 69 by reading the *maps* that the
handlers use, which is where a message's name turns into a lookup. Every one of
those maps was keyed by the identifier in the message and held the machine in the
value, and none of them compared the two.

See rows 68 and 69.

#### 7.49.49 A client with no way to be given a key

The chat page chose between a mock client and the HTTP client by whether a base
URL was configured, and the HTTP client took a token. `setApiToken` existed to
supply it and nothing called it, so the token was the empty string for the life
of every page load. With `VITE_AERIE_API` set the page showed "Client in use: the
HTTP client" and every send was refused with 401 — the control was present, wired
up, and mute.

The page asks for the key now, when and only when it talks to the hub. The key is
held in memory and never in local storage, which is the reason `setApiToken`
exists rather than a config field, and Send is refused until the key is in.

The test mounts the page with no client injected, stubs the base URL, and reads
the header that the request carries. It was run with the `setApiToken` call
removed first and fails there, so it measures the wiring and not the mock.

See row 70.

#### 7.49.50 A phase table that agreed with itself

Phase 4 said `partial` and every row in its table said `done`, and the file's
closing paragraph said every row in Phases 0 to 5 was `done`. Three statements
that cannot all be true, and the one that was wrong is the interesting one: the
table was not the whole of Phase 4. The plan lists capture, the persistence
watcher and its revert, the 1Password provider and the injector, the security
centre, notification channels, what-if replay, and an immutable audit export, and
none of them exists in this workspace.

The first repair was to change the status to `complete`, which was worse than the
original defect: it asserted a fact the code does not support. The audit caught it
before the commit, because the sentence that replaced the status named a scope
decision — that those packages are Version 2 — and the plan says no such thing.

The table now carries a `pending` row for each of the seven, with the check that
established it: no capture code, no file-watch dependency, no `op://` string, no
view under `ui/src` for the security centre, no notifier, no what-if, no export.
The status stays `partial` and names them.

See row 71.

#### 7.49.51 A failure that could not be reproduced

`./scripts/check.sh` failed once, in one test, and the same test passed alone, six
times in a row as a binary, and twice as part of the whole workspace. The exact
assertion was not captured, so the cause is an inference and this row says so.

The inference has something behind it: the test asserts that the session registry
is empty, immediately after a rejection, in a test that first enrolled a machine
over the same context. That enrolment's socket is dropped by a helper, and the
slot is released by the session task when it notices, which is not the caller's
thread. An assertion of emptiness at that moment is racy by construction, whether
or not it was what failed.

The assertion waits now. That is the smaller of the two changes available: the
larger one would be to make the registry signal a drop synchronously, which would
change a production path to satisfy a test.

What this row is really recording is that a gate which fails once and then passes
is worse than a gate that fails every time, because the temptation is to rerun it.
The test now waits; the failure is written down; and the next occurrence has an
assertion message to read instead of a name in a list.

The next run of the gate failed in a different test, with a message this time: the
freeze test's two-second budget for a `SIGSTOP` to show as state `T` in `/proc`.
That one reproduced — it fails under a full workspace run and passes alone eight
times over — so the two have the same shape and not the same proof. A signal
arrives at once; the *observation* of it is a file read from a test thread, and a
parallel run can leave that thread unscheduled for two seconds. The budget for
every signal wait in that module is one constant now, thirty seconds, and it is
only ever paid in full when the signal truly never arrived.

Rows 72 and 73 are why the gate is run before a commit and not after one.

#### 7.49.52 The key that was drawn but never made

Row 65 corrected the plan and the threat model for saying nothing about the key
an approval depends on. This is the other direction, in two other files: they said
something, and it was the wrong thing.

`approvals.md` carried a `GrantBody` with a `key_id`, an `ApprovalGrant` with a
`key_id`, a sentence about a pinned key and a rotation that is detectable through
it. `asset-protection.md` drew the approval key as a child of the master key and
gave it a `hub_keys` row with a 180-day lifetime. The protocol messages and that
table exist, so every one of those statements has a true-looking referent.

What runs is an HMAC. The agent derives the key from `master.key`, which is why
row 65 exists at all. `hub_keys` has no writer, so the public key the hub sends
in a welcome is `00` repeated 32 times, and the Ed25519 type is reachable only
from messages for unbuilt features. A reader of the old document would have gone
looking for a key rotation path and a `hub_keys` row, and found neither.

Both documents now describe the MAC, name the derivation and the two files that
hold it, say that the machine identifier is inside the MAC, state the deployment
rule that the agent needs the hub's master key, and mark the Ed25519 type and its
table as present-but-unused with the reason.

See row 74.

Row 75 is the same paragraph, caught a minute later. Replacing a wrong
description of the signature with a wrong description of the replay record would
have been a smaller error and a worse one, because a reader would have gone
looking for a ledger in the agent and found only an unused type. The lesson is
narrow and worth writing down: a correction is code and needs the same check as
code, which here meant opening `pty.rs` and reading what records the identifier.

#### 7.49.53 One table per phase, and the one that was thin

Row 71 found that Phase 4's table covered five of twelve of the plan's packages.
The same question put to Phase 5 found eight missing ones, and the answer had a
different shape: Phase 4's status said `partial` with every row `done`, so the
contradiction was in the file. Phase 5 said `started`, which is true of every
phase in which something is unfinished, and a status nobody can contradict is a
status that stops no one.

What the eight have in common is that each is a control a client would assume from
the description "OpenAI-compatible with scoped API keys". A key with no scope runs
with the owner's full reach. A response with no `usage` object tells a client that
billing is somebody else's problem. A rate limit that exists for the hub and not
for a key is the broker's control wearing the key's name.

The check for each was one command — does the column exist, does the field exist,
does the string exist — which is the same check that closed rows 53 to 56. The
lesson that keeps repeating is that the cheapest way to falsify a status table is
to grep for the nouns it uses.

See row 76.

#### 7.49.54 The identifier that the tests supplied and the install did not

Row 62 found that an approved job could never run, because the approval never
reached the agent. This is the same control failing one layer down, and it
survived 62 and 65 because every test of the grant path built its own
`AgentConfig` with `machine_id: Some("machine-1")`.

A real installation has no such field. Enrolment writes the identifier to
`<data-dir>/identity.json`, and `agent.json` holds the URL, the roots, and the
egress mode. The terminal path read the identity; the job path read the config and
got `""`. The grant is an HMAC over `(id, machine_id, action_hash, expiry)`, so an
empty machine identifier produces a signature that can never verify, and the agent
reported the only thing it could see: a signature that did not match. The operator
would go looking for a master key mismatch that was not there.

`aerie-agent run` had the same root cause with a clearer symptom: it refused
outright with "run needs a machine identifier in the config" on a machine that had
been enrolled correctly.

Both are fixed by asking the object that knows. The job carries the session's
identifier, the local run reads the identity file, and `verify_grant` refuses an
empty identifier and says which value is missing rather than blaming the
signature.

What found it was `scripts/smoke.sh`: a real hub, a real agent, a real approval.
The 1070 unit and integration tests did not, and could not, because they all
supplied the missing value by hand. That is the argument for the script in one
sentence.

See row 77.

#### 7.49.55 Two commands that were each tested and never used together

The phase table lists `task add`, `list`, `show`, `cancel` as done, and `task
dispatch` as done. Both statements were true, and the pair did not work: `task add`
wrote the payload `{}` and `dispatch` refuses a task that names no command. No test
covered the pair, because the tests build tasks through
`aerie_store::tasks::create` with a payload of their own — the same shape as row
77, one layer up. The command learned to carry the command.

Fixing that exposed the second half, which only a real agent could show. `queue_job`
sent `cwd: "."` for every task, and the guard canonicalized it, so the directory
was the daemon's own: `/home/rmarrs/code/aerie` in this run, outside the allowed
roots, and every dispatched task was refused. On another machine it would have
been a different directory, which is the worse failure — the same task running in
a place nobody named, or in a place inside a root by accident.

The directory travels in the payload now, `task add --cwd` sets it, and the guard
refuses a relative path outright. That last rule is the one worth keeping: a
relative working directory is not a smaller absolute one, it is a different job on
every host.

The smoke run dispatches a task and collects `done`, so the pair is exercised in
the gate from now on.

The smoke run's cancel step is what found row 80. The unit test that covered
`collect` finished a job with `JobStatus::Exited` and exit code one and asserted
`failed`, which is correct and says nothing about a status that has no code. One
line in the collector decided a task's state from the exit code, and the task state
machine has carried a `cancelled` state all along.

The first version of that step also *passed for the wrong reason*, twice. It first
asserted that a terminal always needs an approval, which the code contradicts on
purpose; then, in the export step, its edit to the body matched nothing, so the
export verified and the step reported success for a body it had not changed. Both
were caught by reading the step rather than by the step failing. A test that has
never failed is a test that has not been shown to measure anything, and the edit
now aborts the run when it changes nothing.

#### 7.49.56 A failure with no reason

Rows 62, 65 and 77 are one control failing in three places. Row 81 is the
diagnosis layer under all of them: when a machine refuses a job, the hub said
`failed` and stopped there.

The agent answered every refusal through one branch — an error from the runner —
with `JobExit { exit_code: None, signal: None }`. That shape is also what a crash
looks like, and it is what the kill switch, the allowed-roots guard, and a policy
refusal all produced. The reason existed, in the agent's `tracing::warn!`, on that
machine, where the operator was not.

The fix is a field, and the field is worth more than it looks: `run` now prints
`the kill switch is engaged on this machine; run aerie-agent resume on it to take
jobs again` instead of `the job ended with status failed`. An operator who reads the
first sentence knows what to do; the second sends them to the logs of a machine
they may not have a shell on.

Protocol 1.2 because the field is additive and an older agent simply sends none.
The smoke run now asserts the message, so the reason cannot quietly stop
travelling.

See row 81.

#### 7.49.57 A limit that could not be reached

The file tool encodes a file as hex, so the request is twice the size of the file.
The admin channel accepted 64 KiB of request, which means about 32 KiB of file.
The agent's own cap was 1 MiB, the protocol's read allowance 16 MiB, and the phase
table promised a 1 MiB cap. Three numbers, and the smallest one was not written
down anywhere as the real limit.

It surfaced in a smoke step that moved 600 KiB: refused, instantly, with "the
request is too large". Nothing was broken about the encoder or the guard. The
channel that carries the request was sized for messages that are not files.

The limit is 4 MiB now, and it is justified by the largest thing the channel
carries rather than by a round number: 1 MiB of file, twice for the hex, plus the
JSON around it. The command also refuses an oversized file itself, naming the
number, so the operator reads "the file is 1048577 bytes and the file tool carries
up to 1048576" instead of a sentence about a request they never wrote.

The boundary is now in the smoke run at both ends: 600 KiB crosses unchanged, and
1 MiB + 1 byte is refused with the number.

See row 82.

#### 7.49.58 A quarantine that stopped one door

The queue refuses a job for a machine that is not active, and it has done since
Phase 6. The file and terminal paths called a lookup that read the machine row,
threw the status away, and returned the identifier. So `machine quarantine` stopped
jobs and left the file tool and the terminal working, which is the opposite of what
an operator who quarantines a machine wants: reading its files is the first thing
to refuse, not the last.

Revocation is the same hole with a longer tail. `machine revoke` deletes the secret
and leaves the open session alive, because the command runs in a different process
from the one that holds the sessions. A revoked machine kept serving files until it
happened to disconnect.

The two lookups are separate now: `known_machine` for anything an operator does *to*
a machine whatever its state, and `active_machine` for anything a machine *serves*.
The states are named in the refusal, so a quarantined machine reports
"quarantined" and a revoked one "revoked".

The revocation also cancels the work, which is the half that mattered. A job that
was running when the machine was revoked ends `cancelled`. The cancel travels
through the session that is still open — the one channel a revocation has to a
machine that is already connected — and the hub then settles the row itself, because
a machine that has gone cannot report an exit and a task would wait for it for ever.

The socket does not outlive the credential either. The registry lives in the serving
process, so `machine revoke` asks that process to close the session, and the session
loop selects on a close signal that the slot holds. The CLI still does the store
write first, so a hub that is not running does not stop a revocation; it only means
that there is no socket to close.

The smoke run proves all three: the running job ends `cancelled`, the agent's session
closes by itself, and its reconnect is refused.

See row 83.

#### 7.49.59 The second gate failure nobody could name

Row 72 recorded a gate that failed once and passed afterwards. It happened again in
the agent suite, and this time the only trace was a totals line, because the command
that ran the gate ended in `tail -3`. Three runs of the agent suite and three runs of
the full gate passed.

Two things were wrong and only one of them is about the test. The gate is run by
people and by agents through pipes, and a pipe truncates the message that matters.
`check.sh` keeps the test output in a temporary file now and prints its path when the
step fails, so the next red run explains itself whether or not anybody was watching
the terminal.

The failure is unreproduced. It is not claimed to be fixed, and the row says so,
because the alternative is a note that reads like a fix and leaves the next person
with the same rerun.

#### 7.49.60 The timeout that cancelled nothing

`aerie-hub run` queues a job and waits for it, with a deadline of the job's own
timeout plus thirty seconds. When the deadline passed, the command printed an error
and returned — and nothing else happened. The job was still in the queue. A machine
that was offline stayed offline for a minute and came back, and the dispatcher gave
it the job, because from the hub's side nothing had changed.

The operator saw a failure. The work ran anyway, later, with no output read and
nobody watching. That is worse than a timeout, because a timeout is at least honest
about what happened.

The deadline now sends `Request::Cancel` before it returns, and the error says which
of the two happened: `it was cancelled`, or `it could not be cancelled, so it may
still run`. The second wording is deliberate. A cancel can be refused — a job that
ended between the last poll and the request — and a message that always claims success
would be the same fault in a smaller place.

The path takes thirty-one seconds to reach, which is too long for a smoke step, so it
was verified by hand against the real binaries with an agent that had been stopped:
the command ended after thirty-one seconds, the message named the cancel, and the
stored row was `cancelled` with a reason. The smoke covers the half that keeps it
true — see the next story.

#### 7.49.61 The cancel that only asked

Writing the row above exposed a second fault, and it was the one that made the first
one cost anything. `request_cancel_with_reason` ran one `UPDATE` over
`status IN ('queued', 'running')` and set `cancel_requested`. For a running job that
is right: the hub cannot stop a process, so it asks the machine that holds it. For a
queued job there is no process and no machine holding anything, and the flag was
read by nobody: `next_queued` selected on status alone. The row stayed `queued`, so
the job went out on the machine's next connection and ran.

A cancel is now two cases that do different things. A queued job ends inside the
call — a reason, then `finish_job` with `Cancelled` — and never becomes dispatchable.
A running job keeps the flag and the machine stops it. `pending_cancels` still returns
only real work to stop, which the store test now asserts, because a cancel sent for a
queued job would name a job the machine has never seen.

The smoke proves it end to end: it stops the agent, queues a task whose command would
leave a marker file, cancels it, collects `cancelled`, starts the agent again, waits
for it to take a real command, and then checks that the marker does not exist. Run
against the previous code the step fails twice over — the collect reports `running`,
and the cancelled job runs.

That second observation is the next story.

#### 7.49.62 Queued and running are two different answers

`task collect` printed the task state. A task becomes `running` when it is dispatched,
which happens when the job is queued, so every job in the queue was reported as
`running` — including one on a machine that had been off for an hour. The state that
matters to an operator is the job's, and the store has it: `queued` until a machine
takes it, `running` while it does.

An unfinished task now reports the status of its job. The task state still decides
when a task has ended and `done`/`failed`/`cancelled` still come from the job status
at that point; only the waiting case changed. The queued answer is not cosmetic. It
tells the operator that no machine has the work, which is the moment to look at the
fleet rather than wait.

The smoke asserts `queued` before it cancels, so a future change that collapses the
two answers again fails on the way to the cancel rather than after it.

#### 7.49.63 A failed task that would not say why

Row 81 taught a job to carry the reason it was refused, and `aerie-hub run` prints
it. A task is a different record. `task collect` printed its state, its exit code, and
the tail of its output, and the result row the store kept held no reason at all — so
every task that ended `failed` read the same, whether a machine had refused the
command, the fleet was on hold, no machine was free, or the job had crashed.

The new smoke step for schedules is what surfaced it. The step wanted to prove that a
scheduled R2 write is refused *for the approval it needs*, and the only answer
available was `failed`. A check that cannot tell one refusal from another is not a
check.

A task result carries a `reason` now, the admin answer returns it, and `task collect`
prints it on its own line. The refusal in that path is written by the scheduler, which
is why the store needed one more operation: `tasks::finish` refuses a task that no
machine claimed, and a scheduled run that could not be dispatched has no machine.
`tasks::refuse` ends a pending task as `failed` with its reason, so the run is
recorded where the operator will look instead of staying pending for ever.

#### 7.49.64 The approval that changed where the job ran

The container work has two ways to write a job row. One is `jobs::create_job`, which
every path uses; the other is `approvals::consume_and_queue`, which is the path an
approved R2 job takes, because spending the grant and queuing the job must happen in
one transaction. Two new columns went into the first and not the second.

The result was quiet and wrong in the worst way. A container job with no approval ran
in the container. The same job with an approval ran on the host. The caller was told
nothing in either case: the exit code was real, the output was real, and the only way
to notice was to ask the container something the host cannot answer — `/etc/alpine-release`
— or to read the agent log for the line that says the job will run in a container.

A store test now queues an approved job with a container request and reads the row
back. It fails on the previous code. The rule it protects is worth stating: a value the
caller sent must survive every path that writes the row, and there were two such paths
because one of them has to be a transaction.

The same run surfaced a hazard in the design rather than in a line of code. The working
directory is the one writable mount a container gets, and an agent whose data directory
sits inside it would hand the container `/var/lib/aerie/master.key` — the key that signs
approval grants. A job could then sign its own. The agent refuses a working directory
that contains its own data directory, and says why.

#### 7.49.65 The task that was claimed by nobody

`dispatch` does two things in an order that matters. It claims the task for a
machine, so two dispatch attempts cannot both win, and then it queues the job. The
gate — the fleet hold, the machine status, the policy engine, the approval record,
the artefact check — sits inside the second step.

Every refusal from that gate returned an error and left the task `claimed`. A claimed
task is one that a machine is working on, as far as the state machine is concerned, so
nothing looked wrong: the row was consistent, the audit chain was intact, and
`task collect` said `has no job to collect` because there was no job. The task was
simply gone from the operator's point of view.

The schedule work made it visible and made it compound. A schedule that fires every
second retried the same refused action every second, and each attempt stranded another
task. Sixteen seconds produced sixteen stranded tasks, and the smoke step that proves
an R2 run is refused for its approval could not find the task it had just created.

`tasks::release` puts a claimed task back to `pending`, clears the machine, and leaves
the state honest: the work has not started. `dispatch` calls it on a refusal after the
claim, and the refusal still reaches the caller unchanged. A test dispatches a task
whose command needs an approval, asserts the refusal names the approval, and asserts
the task is `pending` with no job and no machine; it fails on the previous code.

#### 7.49.66 The chain that could not take two writers

The scheduler runs inside the serving process, and it writes: a task row, an audit row
for the firing, a new window, sometimes a refusal. The command line writes too, and so
does the agent's session. Three writers on one SQLite file in WAL mode is normal and
supported — until a transaction reads before it writes.

`append_audit` does exactly that. It reads the head of the chain to know the previous
hash, then inserts the next row. A deferred transaction takes a read snapshot at the
first statement, and when it later tries to write, SQLite checks that no other writer
committed in the meantime. If one did, the write is refused with `SQLITE_BUSY_SNAPSHOT`,
which is reported as "database is locked". The busy timeout does not help: this is not
a lock the process is waiting for, it is a snapshot that has gone stale.

With one writer this never happens. With the scheduler in the process it happens
whenever a tick commits between the CLI's read and its write — rare, and invisible
until a smell: three smoke runs failed in three different places. One could not revoke
a machine. One opened a terminal that printed nothing usable. One queued a job that
was never dispatched, and the caller waited out its timeout. All three are writes that
met a stale snapshot, and none of them named the cause.

`append_audit` takes the write lock before it reads: `BEGIN IMMEDIATE`. A second writer
now waits up to the busy timeout, which is what the timeout is for, and the chain keeps
one writer at a time — which it needs, because the previous hash must be the last row.

The test that proves it opens one file-backed store twice, spawns sixteen appends
across the two pools, and verifies a single unbroken chain with sixteen rows. On the
previous code it fails every time; with the fix it passes, and four smoke runs in a row
pass after it.

#### 7.49.67 The signature nobody could compute

The trigger verifier called `aerie_policy::grant::sign`, which is the approval
grant's HMAC helper. That helper joins its parts with a **NUL byte**, so the value the
hub accepted was `HMAC(secret, timestamp \0 body)`. The documentation said
`HMAC(secret, "<timestamp>.<body>")` — a literal dot — because that is what a shell can
produce and what every webhook convention uses.

Thirteen unit tests passed. They passed because the test helper also called the grant
helper, so both sides agreed on a form no caller could ever send. That is the same shape
as row 54: a value the tests supply by hand and the installation does not have.

The first real `curl` at a real listener was refused with "the signature does not
match", and the reason was invisible from the tests. `hooks::sign` is its own scheme
now, over `<timestamp>.<body>` with a dot, and there is a test that pins the hex against
a value computed by `openssl dgst -sha256 -hmac` — so if the code and the documentation
ever disagree again, one of them fails instead of the operator.

The smoke step that found it also learned something worth writing down: signing a
heredoc body and sending it with `-d` produces a trailing newline the signature did not
cover. The step writes the body once and sends it with `--data-binary @file`, and the
documentation says why.

#### 7.49.68 The listener that would not start without a model

`aerie-hub api` reads `AERIE_BASE_URL`, `AERIE_MODEL`, and a key, and returns a
configuration error when any is missing. That is right for a hub that serves chat
completions. It is wrong for a hub that serves the user interface, the health check, and
the webhooks — none of which call a model — and it meant a fleet with no provider key
could not accept a single webhook.

The listener takes `Option<Config>` now. With one, nothing changes. Without one, it
starts, serves the interface and the hooks, and answers `/v1/chat/completions` and
`/v1/embeddings` with "this hub has no model provider". The smoke starts the listener
with no provider set and drives a signed webhook through it, so the coupling cannot come
back unnoticed.

#### 7.49.69 The path the session did not have

An event trigger queues its work through the admin socket, and the socket lives in the
hub's data directory. `HubContext` carried the store, the registry, the approval key, the
heartbeat, the spill root, and the subnet list — everything a session needs to run a
job, and no path to the socket that queues one.

The tempting fix is to derive it: `spill_root` is `data_dir/job-output`, so its parent is
the answer. That is true today and would stop being true the first time an operator
pointed the spill directory somewhere else on purpose — a large disk, a tmpfs — and the
event triggers would quietly stop working while everything else kept running.

`HubContext` has a `data_dir` field now, set by `serve` from the path it already had. A
test context leaves it empty, and the field's own doc says what that means: no event
fires. The smoke proves the real path by restarting the agent and watching a
`machine.online` trigger start a job.

#### 7.49.70 The secret that opened the wrong door

`trigger add` printed a secret for a connector. It should not have — a connector is
polled, not called — and the fix was one branch. But the printout raised the question the
branch did not answer: if that trigger had a secret, what would it open?

`/hooks/<name>` and `/ping/<name>` looked the trigger up by name, checked that it was
enabled, and never asked whether a request was how this trigger was meant to start. A
signed request to a `machine.online` trigger would have started its command, and the
audit row would have said the work came from a signature — a signature for a secret the
operator was never given, because none was printed for that kind.

Neither route resolves a trigger the hub drives now: `on_event` or `poll_url` set means
`404`, the same answer as a name that does not exist, so a scanner learns nothing. A test
creates one of each kind and signs a request for it.

The lesson is narrow and worth keeping: when a feature adds a new way to *start* a
trigger, every existing way to start one has to be re-read. The set of doors is the
authorisation surface, and a new kind of trigger quietly added a key to each of them.

#### 7.49.71 The flag in the wrong column

`api_keys::issue` gained a column and a bind, and the bind went in one position early.
SQLite does not care: `admin` is an `INTEGER NOT NULL DEFAULT 0`, so a hash prefix was
rejected there or truncated to a number, and `created_at` took the hash. Every key the
function issued was unverifiable, and nothing said so.

The suite stayed green because `issue` was tested and `issue_with` was not: the new
function was exercised only through the command line, which prints a token and does not
try to use it. The failure surfaced the first time an admin key was presented to the
listener.

The fix is one line, and the test is the point: issue a plain key and an admin key, verify
both, and assert the role survived. A column list and a bind list have to agree, and only
a round trip can prove that they do.


#### 7.49.72 The key every machine held

The approval grant is an HMAC, so both ends need the same key, so every agent that
receives approved work carries the hub's `master.key`. §7.10 had already written that
down and had already called it "the weakest joint", and then reasoned the problem away:
an agent that needs approvals is a machine that already runs the owner's code.

The reasoning is wrong in two places. It treats a stolen laptop as the same event as a
running job, and the owner of a laptop that is closed and in a bag has run no code. And
it stops at approvals, when the file that signs them is also the file that decrypts the
store: provider keys, connector credentials, sealed rows, the certificate authority. One
machine, however it is lost, is the whole fleet.

The proof took six lines. Derive the key the way `crates/agent/src/main.rs` derives it,
sign `(id, "m-2", action_hash, expiry)` for a machine the caller is not, and hand the
result to the hub's own verifier. It accepts. The sentence in this plan — a grant for one
machine does not verify on another — was true only of grants the hub signed, which is
exactly the case an attacker does not need.

ADR 0004 said the grant is Ed25519-signed, so the build did not choose the HMAC against
the design; it took the cheaper path past it and never went back. The shortcut then got
written up as a deployment rule, which is how a defect becomes a feature nobody questions.

The fix is asymmetric signing, and most of it already exists. `hub_keys` was created by
migration 0001 and never written. `aerie_policy::grant::ApprovalGrant` is an Ed25519
type with sign, verify, a nonce, and a `GrantLedger`, and no live path calls it: the
fields for `FsWrite`, `FsPatch`, `FsPersistApply`, and capture were built ahead of the
features that use them. What is missing is the wire-up.

1. The hub generates a key pair at store creation, writes the public half to `hub_keys`,
   and sends it in the welcome. Today that field carries 32 zero bytes; `transport.rs`
   checks its shape and ignores it.
2. `aerie-store::approvals::issue` signs with the private half, and `pty.rs::verify_grant`
   verifies with the pinned public key. The HKDF derivation, the `SIGNING_KEY` global, and
   the `master.key` load at agent start all go, and with them the container rule in
   `container.rs` that exists only to keep the master key out of a mount.
3. The protocol carries the key identifier, so an old agent and a new hub refuse each
   other with a version error rather than a signature that verifies against nothing. The
   version is **2.0** and not 1.4: replacing the grant payload with the Ed25519 type is not
   an addition, and a major bump makes both sides refuse at the hello instead of failing
   mid-session on a frame neither can parse.
4. `aerie-agent check` gains the approval-key row that row 98 says the plan promised: the
   pinned key identifier and a fingerprint of the key.
5. Revocation becomes a machine row and nothing else. There is no key to rotate on the
   host that was stolen, because it never held one.

The cost is an enrolment step that no longer needs a secret file, which is also the gain:
`aerie-hub enroll` prints a token, the agent pins a public key, and no operator is ever
told to copy `master.key` to a machine they do not fully trust.

Keeping the HMAC for a while was the other option, with the key derived per agent so a
stolen host could only sign for itself. It was rejected because it keeps the store key on
every machine, which is the larger half of the finding, and because it needs the same
enrolment plumbing to give each agent a distinct derivation. Half the work for none of
the relief.

**Built.** `crates/store/src/hub_keys.rs` generates the pair once, seals the private half
with the master key, and retires a key without deleting it. `crates/store/src/approvals.rs`
signs the body at issue time and rebuilds the grant from the stored signature, so the
delivery path never opens the private key. Migration 0047 adds `nonce` and `key_id` to
`approvals`. `crates/agent/src/pinned.rs` pins the public key on the first welcome and
refuses a later welcome that offers another one. `verify_grant` compares the key
identifier, the machine, the action hash, and the expiry, and records the nonce. The agent
no longer loads `master.key` at start, and `scripts/smoke.sh` proves the file is not in
its data directory while a real approval still runs. Six tests in `hub_keys`, four in
`pinned`, and the existing approval, terminal, and job tests now verify with a public key
only. Row 99 came out of writing the pin test.

#### 7.49.73 The message that never arrived

A smoke run failed once in fifteen and printed `failed` with `exit=127` and nothing
else. That is the least useful failure a harness can give: 127 means "the program was
not found", the shell normally says which program, and this run said nothing.

The sentence existed. `setpriv` wrote `failed to execute
/home/rmarrs/code/aerie/target/debug/aerie-agent (deleted): No such file or directory`
to its own standard error, the agent captured that stream, and the hub stored it. Then
`tasks::collect` built its result from `stdout_tail` and dropped the other stream, so an
operator who asked the task what happened was told the state and the exit code of an
answer that was already written down.

The cause of that particular 127 was two `cargo build` runs racing: a rebuild replaced
the agent binary under a job that was already running. The lesson is not the rebuild. It
is that the harness had no way to say so, and neither did the product.

Rows 80, 87, 88, and 90 all live in this corner for the same reason: a task is a second
record of a job, and every field that is not copied across goes missing exactly when
someone needs it. `stderr_tail` travels now, `task collect` prints it under a `stderr:`
line, and the test writes only to standard error. The smoke step also dumps the task,
the schedule, and the agent log when a scheduled run fails, so the next intermittent
failure leaves evidence instead of a single word.

#### 7.49.74 The event nobody recorded

The notification decision was "a rule over audit actions". The first rule watched `job.finished`
with `status=failed`, a job exited 2, and nothing fired. The rule engine was correct and the
reader was correct; the audit log simply never held the event. The agent writes `job.finished`
into its own store, the hub updated the job row, and the hub wrote one log line. A job's end
was the most interesting thing that happens to a job and the fleet's record did not have it.

Two lessons, both about where a record belongs. A row in `jobs` is state and a row in
`audit_events` is history, and a feature that reads history needs both to exist; the first
consumer of the audit trail found the gap on its first run. And the hub is a separate writer
from the agent, so "the machine recorded it" is not "the fleet recorded it" — a reader at the
hub cannot see the agent's local chain at all.

The hub appends `job.finished` with the status, the exit code, and the reason the machine gave,
and never the argument vector, because an audit row is copied into exports. A failed append is
an error line and not a broken session: the job has already ended, so there is nothing left
to fail, and the record has to be tried again by whoever reads the log.

The rule engine itself is small — a rule is a row, the reader walks audit rows past a cursor
that never moves back, a stale action is skipped when it starts with `notification` so a rule
cannot feed itself, and the summary is built from the action, the status, and the machine and
never from the detail. The smoke run proves the whole chain: a rule fires for `ls` on a missing
path, a disabled rule sends nothing, and the local transport writes its row.

#### 7.49.75 The bookkeeping the caller kept

The budget decision was three sentences: six an hour, a pause after three denials of the
same action, and a suggestion when the same action is approved twice. The first two need
history, and the history existed — `approval.issued`, written by `aerie-hub approve` right
after it called `approvals::issue`.

Writing the counter showed the seam. The row that says an approval happened lived one call
away from the call that makes one, so a second caller would have issued approvals that no
budget saw. There is no second caller today; the API approval flow in Phase 5 is one the plan
already owes, and a control that silently covers one entry point is worse than no control,
because the owner believes it.

The row is written inside `issue` now: the function that makes the state writes the record of
it, in one place, and the command stops writing a duplicate. The budget then reads
`approval.issued` and knows about every approval the store ever made. The sentence to keep is
the one rows 88, 100, 101, and 102 all teach: the record belongs beside the state, because a
record that a caller keeps is a record that the next caller forgets.

Two smaller decisions came with it. A denial is an audit row and not a table: there is no
grant to spend, and `approval.denied` in the chain is what the denial rule reads. And the
suggestion after a repeated approval prints a line and writes nothing — a narrow standing
grant is a policy rule an owner writes, and a tool that writes its own exceptions is the
thing the approval flow exists to stop.

#### 7.49.77 The request the proxy did not record

The project model has three parts: what a project is, what it may spend, and which requests are
its own. The first two are new tables and a check. The third was already half-built, and asking
where the check would run is what showed it.

`chat` resolved `X-Project` for the planner path and returned before it for the pass-through
path. That return was four lines above the audit row, so a request that the proxy answered wrote
no `api.request` entry at all — no project, no status, no size, and no client key hint. It also
stepped over the model scope check, which sat above the same return. The mode that spends the
owner's provider key under the owner's own credential was the one the hub could not see.

The order is now: authenticate, resolve the project, check its budget, check the model scope,
run the mode, record the request, charge the spend. Both modes pass through the same six steps,
and the only thing the pass-through path adds is a reason the machine header does not apply —
the hub runs nothing there, so there is no machine to narrow.

Two smaller decisions came with it. A budget that is reached answers `402` with the project's
name, because the cost of a retry is another paid call and the answer to "who do I ask" is the
owner. And a streamed reply carries no `usage`, so it is charged one call and no tokens: the
alternative is for the hub to count tokens itself, and a count the provider disagrees with is a
budget the owner cannot reconcile.

#### 7.49.76 The frame nobody kept in the clear

Row 103 said a kept screenshot is plaintext, and it was right about the fact and wrong about the
reason to stop there. The decision had named the store key; an agent holds no store key since
7.49.72, so the writer of the command concluded that the choice was a plaintext file or a
fleet-wide key on every machine, and chose the file. That is a choice between two keys, and the
agent has a third.

The identity secret in `machine.json` is a 32-byte key that the agent already holds, already
protects with a recorded file mode, and already uses to say which machine it is. A frame sealed
with a key derived from it — HKDF-SHA256 with a fixed salt and the machine identifier as the info
— is unreadable from a copy of the captures directory, unreadable with another machine's key, and
readable on the machine that took it, which is where anyone would read it. Nothing new is stored,
nothing is fetched from the hub, and no key is copied anywhere.

The lesson is narrow and worth writing down: "the key the decision named does not exist" is not
the same as "no key exists", and the difference is a search, not a verdict. The same question was
still open for a second day when this was written.

Two details the code needed. The extension is `.sealed`, not `.png`, because a file whose name
says PNG and whose bytes do not is a trap for the next reader; and the pruner takes both
extensions, because a retention rule that skips what it does not recognise is not a retention
rule. The opener refuses a plaintext frame by name rather than reporting a decryption failure, so
a reader is told what is wrong.

#### 7.49.78 The screen that was not the screen

Adding a Wayland backend is a small piece of code and a large question: which backend does a machine
that reports both a Wayland display and an X display use? The answer that was in the code was "X11",
because the X11 backend asked whether `DISPLAY` was set and nothing asked anything else.

That answer is wrong on the common desktop. A Wayland compositor with Xwayland sets `DISPLAY` so that
X11 clients keep working, and Xwayland's root window is a window in the compositor: it shows the X11
clients and none of the native ones. A screenshot of it is a real PNG of the wrong screen, and the
command's output — a hash, a size, a frame that exists — is indistinguishable from a correct one. It
is the class of defect this project keeps finding: not a crash, an answer that is confidently wrong.
A person who asked for a screenshot of a browser running natively on Wayland would have received a
picture of the desktop behind it and no reason to doubt it.

The session decides now, and the decision is a function with its own test rather than three lines
inside the command: `backend_for(target, wayland)` returns the portal for a Wayland session and the X
server otherwise, and refuses a window identifier on Wayland with the substitute named.

The portal half is honest about its proof. The D-Bus call, the predicted request path, the match rule,
the answer, the URI decoding, and the deletion of the file the portal leaves behind are all exercised
against a fake portal on a private session bus, started by `dbus-run-session` in the gate. What is not
exercised is a real compositor, because this build environment has no Wayland session, and the row
that records the feature says exactly that rather than implying a screenshot was ever taken on one.

#### 7.49.79 The dialect this store was written in

The plan has asked for Postgres and a second hub since Phase 7, and the row that recorded it
said the work was a design change and not a task. Writing the design turned that sentence into a
number, which is the only useful shape for it.

The number is 432: `SqlitePool` appears 432 times in 51 files, because the pool is passed to
every store function and to the hub that passes it around. Beside it: 18 of the 54 migrations
hold a construct only SQLite accepts — 24 `STRICT` tables, 6 `AUTOINCREMENT` columns, and 15
triggers whose bodies are written in SQLite's `RAISE(ABORT, …)`. Thirteen of those triggers are
append-only guards on audit rows, key envelopes, and receipts, which are guarantees and not
conveniences; the other two are the single-owner and single-workspace invariants, and the first
of those is the row the Teams work removes.

So the decision has three parts and one hazard. The parts are a dialect-separated migration set
with a catalogue-parity test, one `AnyPool` behind accessor helpers, and the SQL written in the
common subset. The hazard is the second hub: today the hub *is* the state — the sessions, the
admin socket, the dead-man switch, the scheduler lease and the rate-limit buckets all live in one
process — so a second process on one database would double-fire every schedule and answer the
same job twice. The lease is therefore the heart of it and not an afterthought: `hub_lease` with
`SELECT … FOR UPDATE SKIP LOCKED`, an epoch that increments on takeover, and a hub that stops
serving when it cannot renew, because a hub answering from a stale queue is worse than one that
is down.

Two smaller decisions came with it. The thirteen append-only triggers become one PL/pgSQL
function bound to thirteen tables, because thirteen copies of a rule is thirteen places to miss
when a table is added. And a SQLite deployment refuses a second hub at startup: a lease in a file
that two processes cannot both reach is not a lease, and saying so is better than a failover that
appears to work until two hubs write at once.

#### 7.49.80 The build that had never run

The component page has said since the first week that the agent cross-compiles for Linux,
Windows, FreeBSD, and macOS. What was true is that the code was *written* for those platforms: the
fallbacks existed, gated, and none of them had been compiled, because every build and every test in
this repository ran on one Linux host.

The first acceptance run on a Windows machine took four minutes to produce sixteen errors, and
every one of them was the same mistake in a different place: Unix code compiled where there is no
Unix. `rustix::process::geteuid()` in the container runtime; the `persist` watchdog, whose module is
gated but whose command was not; `rustix::pipe` and `std::os::fd` in the injection path; the
clipboard's and capture's non-Unix fallbacks, which had never been type-checked and so had a missing
import and a struct field that does not exist there; a `Grant` type that protocol 2.0 renamed to
`ApprovalGrant` and that only a Unix build ever compiled; and a machine lookup gated on Unix for no
reason at all.

Two of them were mine from the same week: the capture field, and an early-return stub in the
injection path that left the rest of the body compiled and referring to a pipe that does not exist.
The lesson in that one is small and sharp: a `#[cfg]` on a *block* inside a function does not
remove the function, and the stub has to be a second function with the same signature.

What the run bought is not only the fix. On Windows 11 the binary now builds, initialises a store
with a master key and a schema at version 54, verifies its audit chain, and passes eleven doctor
checks with none failed. That is a claim the project can make because it was run, and the row that
records it says exactly how far it goes: the suite on Windows, and FreeBSD at all, are still
unproven.

#### 7.49.81 The build output that was in the repository

`.gitignore` has said `/target/` since the first commit. A leading slash anchors the pattern at the
repository root, so the rule ignores the workspace target directory and nothing else. When the fuzz
crate arrived it built into `fuzz/target`, and the first `git add -A` after a build committed all of
it: 1404 files, 693 MB of object files, incremental caches, and lock files.

The damage was not the disk, although that is real. It was that the tree was never clean again. The
`fuzz-target-check` step of `scripts/check.sh` rebuilds those files every run, so every gate run left
a diff behind — and a diff made of build output is a diff in which a real change can hide, and one
that a reader has to sift to find the files that matter. Every `git status` in this project has been
wrong for weeks.

The rule is `/fuzz/target/` now and the directory is untracked. The general form of the mistake is
worth stating because it will happen again: an ignore rule that names a path is a rule about one
place, and a build system is free to put output in as many places as it has crates. The suite itself
is now the check — if a gate run can make the tree dirty, the next person sees it.

#### 7.49.82 The pool swap that was not a swap

ADR 0014 stage 2 is one sentence: `SqlitePool` becomes `AnyPool` throughout, and the places
that need a concrete type get accessor helpers. That reads like a type alias, and it was
written before anything was measured. Forty-seven files and 464 query call sites is too much
refactoring to start on a sentence, so the driver was measured first, against PostgreSQL 16
with `sqlx` 0.8.6, on the question the sentence does not ask: does the same SQL text run on
both?

It does not. `sqlx::Any` does not translate placeholders. `SELECT CAST(? AS BIGINT)` reaches
Postgres unchanged and is a syntax error at the server — a failure so total that the swap
would have been reverted file by file, since it turns every query at once into a query that
only SQLite can run. `$1` is accepted by both, because Postgres reads it as a positional
parameter and SQLite reads it as a named one; `$1` used twice is one parameter in both, which
is not true of two `?`; and `LIMIT $1` and `OFFSET $1` infer correctly with no cast. So the
conversion is mechanical, is 356 literals in 47 files, and is the real content of stage 2 —
along with `install_default_drivers()`, without which every connection fails at runtime.

The second measurement is the one that shapes the schema. The driver decodes nine types:
`Null`, `Bool`, `SmallInt`, `Integer`, `BigInt`, `Real`, `Double`, `Text`, `Blob`. A query
that returns anything else fails *at the client*, after the database has done the work:
`SELECT now()` reports *Any driver does not support the Postgres type PgTimestamptz*. A
Postgres schema written the way a Postgres schema is written — `timestamptz`, `uuid`,
`numeric`, `jsonb` — would be a schema this store cannot read. It stays in the four types the
SQLite schema already uses, which means the first Postgres migration is a transcription and
not a redesign, and the catalogue-parity test becomes the thing that keeps a future column
from being the obvious, unreadable type.

What the measurements bought is a stage that can be started, and a count that decides when it
is finished: `scripts/sql-placeholders.py` prints what is left and `--enforce` fails on it,
so the number can only fall. What they cost is the assumption that a store written for one
dialect is a store that a second dialect can read with the same text. It is not; it is a store
whose text has to be moved into the overlap, and the overlap turned out to be smaller than the
sentence implied but big enough to hold this SQL.


#### 7.49.83 The pool swap, done

Stage 2's second half is the one that was described as a type alias: `SqlitePool` becomes
`AnyPool`, and the places that need a concrete type get helpers. Fifty-one files held 430
mentions of the pool, nineteen of them row types and four a transaction marker, and every one
of them changed. The compiler was the guide, and the compiler was almost enough: the workspace
built on the first pass, and only two things came out of it that a build cannot show.

The first is that a `bool` cannot come out of a row. Writing one works — the layer converts a
`bool` to an integer for SQLite — but a column declared `INTEGER` decodes as `i64`, and asking
for a `bool` is a type error at the client, not at the database. Two plugin readers did that
and the other sixteen flag readers in the store already compared an `i64` to zero, so the
convention existed and two places had missed it. There is one helper now, and it is the only
place a flag becomes a `bool`.

The second is quieter and would have been worse. Four inserts returned the identifier of the
row they had just written, using the SQLite result's `last_insert_rowid()`. The shared result
carries `last_insert_id`, and the SQLite driver fills it with `None` on every result, so the
four functions would have returned nothing and no test was watching the value — a key-envelope
enrolment that reports no identifier is a shape that only shows up when a caller goes looking.
They use `INSERT … RETURNING id` and fetch a scalar, which is also the portable answer: one
statement, on the connection that wrote it, in both dialects.

One assumption from the ADR turned out to be unnecessary. It said the driver installation
needs a `Once` guard, because installing twice is an error. `install_default_drivers` holds
that guard itself, so the store calls it plainly and the second call is free.

The pragmas are the part that needed the hook the ADR predicted. `AnyConnectOptions` keeps
only the connection string, so `create_if_missing` became `?mode=rwc`, and WAL, foreign keys,
and the busy timeout run in `after_connect`. That hook is per connection and the pool holds
five, so the test that matters is not "does the store have foreign keys on" but "does every
connection in the pool have them": it takes four connections at once, holds them, and reads
all three pragmas back from each. It passed on the first run, which is the only reason to trust
the hook.

The third defect came from the machine that is not this one. The suite was green on Linux and
thirty hub tests failed on Windows with *unable to open database file*, because the pool is now
reached through a URL and a URL is parsed before the driver sees it: `sqlite://C:\Users\…`
has `C:` for an authority, so the drive letter became a host name and the driver was handed a
relative path. The SQLite driver had always read that string as a filename because it never
parsed it, which is exactly the kind of behaviour a swap to a shared layer takes away. The path
is percent-encoded after the scheme now, so it is opaque on both platforms, and the test that
proves it decodes a Windows path back through the driver's own parser, which means it runs on
Linux. The Windows suite is 1169 tests with none failing.

What the stage cost, in the end, is one long mechanical pass, three defects that only a
running suite could find, and one deviation from the plan that made the code more portable
than the plan asked. What it bought is a store that a second dialect can be pointed at
without touching a query.


#### 7.49.84 One schema, two dialects

Stage 3 is a second set of migrations. The obvious form — write fifty-four files twice and
keep them in step by hand — is a set of files that is correct on the day it is written and
wrong the first time someone adds a column. So the PostgreSQL set is generated instead, by
`scripts/sqlite-to-postgres.py`, and `--check` fails the gate when the generated files do not
match what the SQLite set says. There is one source of truth, and adding a migration to one
dialect alone cannot be committed.

The generation is short because the schema was already in the overlap, and the ADR is why.
Four constructs needed a translation. `STRICT` is a SQLite table option with no PostgreSQL
equivalent, and it is safe to drop because `STRICT` is what `TEXT`, `INTEGER`, `REAL`, and
`BLOB` already mean in PostgreSQL. `INTEGER PRIMARY KEY AUTOINCREMENT` becomes an identity
column one size wider, because the shared layer decodes a PostgreSQL `INTEGER` as four bytes
and every identifier in this store is an `i64`. `INTEGER` becomes `BIGINT`, `REAL` becomes
`DOUBLE PRECISION`, and `BLOB` becomes `BYTEA` for the same reason. And fifteen `RAISE(ABORT)`
triggers become one PL/pgSQL function that raises a check violation with the message it is
given, plus fifteen one-line triggers that pass their message to it.

Two of those triggers could not be translated mechanically. `users_single_owner` and
`workspaces_single_default` count rows in a `WHEN` clause, and a PostgreSQL trigger's `WHEN`
may not hold a subquery, so both become a function that does the count in its body. The
generator knows them by name and emits the function next to the trigger.

The first run of the generated set applied cleanly to PostgreSQL 16 with no edits, which was
a surprise and is not the same as being right. What made it right is the second half of the
stage: `scripts/postgres-check.sh` creates a scratch database, lets the store migrate it, and
then compares its catalogue with an in-memory SQLite store — every table and column, and every
trigger name. It starts from an empty server every time, so a leftover schema cannot make it
pass, and it reports that it was skipped when no server answers, because a gate run on a
laptop must still pass.

That comparison found the tenth type. Every column of `information_schema.columns` and of
`pg_trigger` is a `name`, not a `text`, and the shared layer refuses it: *Any driver does not
support the Postgres type PgTypeInfo(Name)*. The nine types in the ADR were gathered from
ordinary DDL; a system catalogue is the one place a query has to cast, and a future
PostgreSQL query that reads a catalogue will hit it again.


#### 7.49.85 One hub serves

Stage 5 is the one where two hubs become safe. The design in the ADR was a `hub_lease` table
taken with `SELECT … FOR UPDATE SKIP LOCKED`, and the first thing writing it showed is that
the clause does not exist in the layer this store runs on: SQLite has no row lock to take, and
`Any` cannot express a statement that one dialect knows and the other does not. The lemma from
stage 2 applies again — the SQL has to live in the overlap — so the lease is not a new table at
all. `leases` already holds a holder and an expiry for the scheduler, with the property that a
holder renews and an expiry frees the row. The hub lease is a row named `hub` in that table,
and the one thing missing was a counter.

Taking it is a single statement: insert epoch one, or update the conflicting row and increment
the epoch, but only where the row has expired, and return the epoch. That is atomic in both
dialects without a lock, it tells the winner which term it is in, and it cannot hand two hubs
the same term. Renewal is separate and refuses to resurrect an expired term, which is the case
that matters: a hub that was asleep past its expiry may already have been replaced, and a
renewal that quietly moved the expiry forward would be a second writer with a valid-looking
lease.

What a hub does with the term is the other half. The listener now takes a stop signal, so the
accept loop is a select between a connection and the signal; when the signal fires the hub
stops accepting, closes every live session through the registry, and returns, which drops the
admin socket. A hub that keeps answering with a stale view of the queue is worse than a hub
that is down, and the sessions are part of answering. The renewer sets that signal when it
cannot renew. The signal is a `watch` value set with `send_replace` rather than `send`, because
`send` fails when no receiver exists yet and a renewal that fails before the listener starts is
a hub that kept serving after it lost the term.

The last piece is the one a person notices: a hub stopped with `SIGTERM` or Ctrl-C gives the
lease up instead of dying inside its accept loop. The expiry covers a crash, and a crash is
slow by design — fifteen seconds — but a clean stop is a handover, and a handover should not
cost fifteen seconds. Both signals now drain the listener, release the row, and exit.

`scripts/failover-check.sh` is the proof, and it uses two real hubs because nothing smaller can
show a lease arbitrating. It runs in two phases against two stores. The first gives the leader
a hard death and watches the standby take the term fourteen seconds later, with epoch two, from
a port the standby was not allowed to open before. The second stops a hub cleanly and takes the
replacement inside a second. Both phases assert what the first version of the script got wrong:
that a port opening *later* is not a port that was open, so the "not serving yet" check is one
connection attempt and not a poll.

What the stage does not do is stamp the epoch on the rows a hub writes, and that is the part
the ADR calls split-brain detection rather than split-brain prevention. The terms exist and are
counted; nothing yet records which term wrote a row. That is the next stage, and the ADR says
so.


#### 7.49.86 The first Postgres run

The port had a schema, a pool, and a lease, and nothing had ever pointed a hub at a real server.
`--database-url` is the last piece needed to do that, and the first run found two defects before
it found anything else.

`store init` failed at once: *syntax error at or near "IMMEDIATE"*. The audit chain takes the
write lock before it reads the head, because a deferred transaction that upgrades on the insert
is refused on SQLite, and the statement for that is `BEGIN IMMEDIATE`. PostgreSQL has no such
statement. The lock is now chosen by the dialect the process opened: SQLite keeps
`BEGIN IMMEDIATE`, and PostgreSQL takes `pg_advisory_xact_lock`, which is held for the
transaction and released at the commit — the same guarantee, spelled the only way each server
can spell it. That is the first place the store needs to know which server it is talking to
inside a query, and the dialect is now remembered once at the store's first open.

With the store created, the chain verified over three rows, and the smoke run went sixty-six
steps before the next defect: a job that exited zero was recorded as `failed` with
`output_gap`. `append_output` asks `COALESCE(SUM(data_len), 0)` for how much of a stream is
inline, and PostgreSQL's `sum` over a `BIGINT` returns `numeric` — a tenth type the shared
layer cannot decode, after `name`. The chunk was refused as a gap and the job was settled
incomplete. The SQL casts the total to `BIGINT`, which SQLite accepts too.

Two defects in one run is the shape of this port: the dialect leaks through anything that is
not a plain statement over the four portable types, and only a real server shows where. The
smoke run reached step sixty-six of seventy-one and then failed on a project's daily budget —
the second request went to the provider instead of being refused with 402 — which is the next
thing to chase, and is recorded here rather than fixed, because the run that proves a fix has
not been made yet.

The budget step was the third. The spend row the step expected was not there at all, which
turned the question from "is the budget read" into "is the spend written". It was not:
`ON CONFLICT … DO UPDATE SET calls = calls + excluded.calls` is unambiguous on SQLite, where
only the existing row is in scope, and PostgreSQL refuses it as ambiguous, having both rows in
scope. The hub logs a failed spend and answers the request anyway — the client has its reply
and the count is the hub's problem — so nothing in the response said a word, and the second
request went to the provider. Qualifying the target row fixes it on both servers.

With those three fixed the whole smoke run passes against PostgreSQL 16: ninety-two steps,
including the audit chain. That is one hub on one server, which is the first half of the
acceptance for this stage. The second half, two hubs on one server, is what the lease was built
for and has not been run yet.


#### 7.49.87 The terminal that stopped printing

The gate went red on a step that had nothing to do with the work: `an R0 terminal with no
approval opens and prints`. The terminal produced no output and no error, on three consecutive
runs. The smoke passed on the commit before the hub lease, so the lease was the suspect.

Bisection took two builds. Disabling the task that waits for a stop signal made the run pass;
narrowing that task from `SIGTERM` and `ctrl_c()` to `SIGTERM` alone made it pass as well. So
installing a `SIGINT` handler in the serving hub broke `aerie-hub pty`, and I do not know why: a
signal disposition is reset on `exec`, the child is a separate process, and nothing in the
script sends an interrupt. A guess is available — the terminal path is the one thing that cares
about how the process group handles the interrupt — but a guess is not an explanation, and this
record does not get to pretend it has one.

What the code does now is the smallest thing that is understood. `SIGTERM` is handled and hands
the lease over at once, which is what `scripts/failover-check.sh` proves in under a second.
Ctrl-C is not handled: it stops the hub the way it stops any process, and the term expires
fifteen seconds later so the standby takes over anyway. Windows, which has no `SIGTERM`, has no
clean handover at all.

The general lesson is the one this project keeps relearning: a change that is right on its own
can break a path three thousand lines away, and the gate is the only thing that will say so. The
narrower lesson is that "handle the signal and do something tidy" is not free in a process that
also owns a terminal.


#### 7.49.88 Eighteen seconds of silence

The gate turned red on `an R0 terminal with no approval opens and prints`, then on the first job
of the smoke, then on every run. Two of those failures were the same fault wearing different
clothes, and finding it took two wrong guesses and one probe.

The evidence was a timeline. The hub logged `job dispatched`, then nothing; fifteen seconds
later it logged `session went quiet` and closed the session; the agent logged `job accepted`
twenty-three seconds after the session opened and was reset a moment later. So the agent was
alive and idle — every thread asleep on a futex, one on `ep_poll` — and yet sent no heartbeat for
fifteen seconds while its heartbeat interval was five.

The first guess was that hashing the executable was slow. It was dismissed because `dd` read the
213 MB binary at 2.2 GB/s. The second was the pragma hook from the pool swap, which was
plausible and wrong. The probe settled it: two lines around `self_hash`, one run, and the log
said `PROBE self_hash done ms=18457` for the first session and `ms=0` for the second. The `dd`
measurement had been warm cache; the agent reads its own binary cold, right after a build, on a
machine with heavy I/O.

The defect is not that the read is slow. It is *where* the read happened: after the welcome,
before the loop that answers heartbeats. A session that cannot answer for eighteen seconds is a
session the hub must close — a hub that waited longer would wait longer for a dead machine — so
the bug is that the agent made itself silent. The read now starts before the socket is opened,
runs once per process on a blocking thread, and no session waits for it. A heartbeat sent before
the read finishes carries an empty hash, which the hub already treats as "nothing to record", so
the only cost is a few seconds in which the integrity hash is not yet known — and that is what
the hub already says about an agent it cannot hash.

Why the gate was green earlier on the same source is the part worth keeping: the first read is
cold only after a build, and a build is what the gate does. The fault was always there; the
sequence was not.


#### 7.49.89 The first step out of a single owner

Version 1 is one person by construction: a trigger refused a second row in `users`, and the role
column allowed one value. Team accounts start by removing both, and the removal is small only if
you do not look at what enforces it.

SQLite cannot drop a CHECK constraint, so the only way to widen the role is to rebuild the table
and copy the rows — and a rebuild is the migration shape that loses data. It is safe here because
`defer_foreign_keys` holds the references that point at `users` until the rename has put a table
of that name back, and because the copy is a plain `SELECT` of every column. A test proves it the
only way worth trusting: it builds a store at version 55, inserts an owner the way the old schema
required, applies 56, and asserts the account is still there and that a second one can be
created. PostgreSQL needs none of that — it drops the constraint and adds a new one — so this is
the first migration authored twice.

That is a change to the rule that a migration has one source of truth, and the rule was worth
keeping, so the exception is explicit rather than accidental: `sqlite-to-postgres.py` names the
files it does not generate, refuses to run when one is missing, and the parity check still
compares version numbers across the two sets, so the two cannot drift apart in number even where
they differ in text.

The rule that survives is that an installation always has somebody who can administer it. It is
not a trigger, and that is deliberate: it is a rule about a set of rows — "at least one enabled
owner remains" — and SQLite has no statement-level trigger. A row trigger would refuse the very
update that keeps the installation working. The store enforces it in one place, `set_role` and
`set_disabled`, and a disabled owner is not a way around it.

The commands are `user add`, `list`, `role`, and `disable`; the password is read from standard
input because an argument is visible in the process list to every account on the machine. What
this step does not do is anything *across* accounts: a record still has no team scope, no
visibility level, no role binding on a project, and the criteria signer is still "the oldest
enabled owner" rather than the person who acted. Those are §7.45, and they are the rest of the
phase.


#### 7.49.90 The event was right, the read after it was not

The freeze test flaked a second time, and the second time is the interesting one because the
first fix was right.

Row 110 replaced a poll of `/proc/<pid>/stat` with `waitpid(WUNTRACED)`, on the argument that the
kernel raises an event when a child stops and a poll can ask too early. That argument holds, and
the test still failed — because it used the event to decide *when* to ask, and then asserted on
the first answer with no tolerance. A process that was in an uninterruptible read is reported `D`
until it actually reaches the stop, so `/proc` disagrees with the event for a moment. The failure
message said so plainly and looked like a contradiction: *the kernel never reported the child
stopped: /proc says Some('D')*. The kernel had reported the stop; the read had not caught up.

So the poll is still wrong as the *trigger*, and still needed as the *observer*. The event decides
that the stop will happen, and a bounded poll reads `/proc` until it says `T`. That is not a
sleep: it is a retry with an event behind it, which is the same shape the transport test took when
it retried a connect.

Two flakes in the same test is a reminder that a test with a time limit is a test that measures
the machine as much as the code. The first failure was a real mistake — polling for a state
instead of waiting for an event. The second was the opposite: trusting a read to agree with an
event immediately.


#### 7.49.91 Who signed this

`criteria sign` wrote `current_owner` into the `signer` column. With one account that was
correct and uninteresting; with several it is a lie that is hard to see, because the column is
populated and looks like an answer. The signature itself signs a hash, so the identity was never
in the cryptography — it was in a field that said "the oldest account did this".

The command takes `--as <name>` now, and the account is resolved before the command acts: an
unknown name or a disabled account fails before anything is written, which is the only order
that cannot leave a record naming somebody who is not there. The signer parameter is required
rather than defaulted, so a caller has to say who is signing instead of inheriting an answer.
The audit row for `criteria.signed` names the same account, so the two records agree.

Verified on a real store with two accounts: signing `--as jesse` writes jesse's identifier into
`criteria_sets.signer` and into `audit_events.actor_user_id`, and `--as ghost` is refused. The
default is still the oldest enabled owner, so a single-account installation is unchanged.

What is left is the rest of the record. The 59 other places in the command line that write an
audit row still pass no actor, and they should name one; the acting account is resolved per
command now, so that is a mechanical change rather than a design one.


#### 7.49.92 The appliance that cannot link

The cross-platform row has said "FreeBSD: not yet run" for weeks. First the reason was that the
appliance refused this machine's key; then, once the key worked, that it had no C compiler. The
second reason was treated as the blocker, and a route was proposed: build with `sqlite-unbundled`
so that `libsqlite3-sys` does not need to compile C, and see whether the rest of the tree follows.

It does not, because the actual blocker is one layer down. On `ics360-defender`
(FreeBSD 14.0-CURRENT) there is no `cc`, no `clang`, no `gcc` — and **no `/usr/bin/ld`**. A
missing C compiler is survivable for a tree that is mostly pure Rust. A missing linker is not:
`rustc` drives the linker through `cc`, and with neither present, the first `cargo build` fails
before it has read a single line of our code.

The route out through packages is closed too, and closed in a way worth writing down: the only
configured repository is the vendor's, and its metadata cannot be fetched at all —
*pkg+:// implies SRV mirror type* — while the official `FreeBSD` repository is disabled on the
image. So the appliance will not accept a toolchain even if somebody decided it should.

The honest answer is that FreeBSD is **unproven**, not "pending": nothing has been built, nothing
has been run, and the machine that was going to prove it cannot produce a binary. The routes that
would prove it are a stock 14.x virtual machine on a host that has a toolchain, or a stock install
where `pkg install rust` is possible. Both are real work, and neither is a change to the code, so
the row now says unproven with the evidence beside it and the phase does not claim a platform it
has never run on.

The general lesson: "the next blocker is the only blocker" is an assumption, and it is worth one
command to test. Here the test was `ls /usr/bin/ld`.


#### 7.49.93 The chain that could not say who

The audit chain records an action and a detail. It has a nullable `actor_user_id`, and 36 of the
59 places the command line calls `append_audit` filled it. The other 23 — `machine token`,
`policy`, `trigger`, `schedule`, `plugin`, the key unlocks — passed `None`, which was honest while
an installation had one account and one operator: whoever could run the command was the owner, so
the field added nothing. Team accounts took that away. The same command can now be run by several
people, and a row that names nobody is a row that cannot answer the question the chain exists to
answer.

The fix is small because of a decision made in the previous step: the acting account is resolved
once, after the store is open, and kept in one slot. Threading a user identifier through fifty
functions would have been the obvious shape and the wrong one — every new command would have to
remember to pass it, and the failure mode of forgetting is a silent `None`. With one slot, a call
site either reads it or does not, and the compiler cannot help, but the count of `None` call sites
is a number somebody can check, which is what found this in the first place.

Two properties are worth stating because they are easy to lose. A named account that does not
exist fails *before* the command acts — measured, not asserted: an `--as ghost` run leaves the
audit row count unchanged. And a bootstrap records the account it is creating, because at that
moment it is the only actor there is; my first reading of the code assumed those rows came from
the change, and they did not, which is the sort of thing a query settles and an assumption does
not.


#### 7.49.94 The page that says which hub is answering

Stage 6 ends with the operator surface. Two hubs on one database raise a question that no
command on either machine answers: which one is serving, and which term is it in. The status
route carries the answer now — the lease holder, the epoch, and the time of the last renewal —
alongside the store's dialect, and the interface shows both on the fleet card. An operator reading
a stale epoch is looking at the first sign of a takeover.

Nothing new was needed in the store: `leases::current` was already there for the failover check,
and the route is a read like its siblings. The interface change is three lines and a fixture, and
the test asserts the epoch rather than the wording, because the epoch is the fact and the sentence
around it is decoration.

That closes the stage's acceptance: a Postgres deployment, two hubs, a term that moves, and a page
that says so. What the stage does not have is a *write* surface — a browser cannot take the lease,
stop a hub, or drain one — and that is deliberate: the admin surface is read-only by design, and a
takeover is something the lease does on its own when a hub stops renewing.


#### 7.49.95 A desktop is not a job container

A job container is a short-lived process with no network, one writable directory, and a kill that
removes it. A desktop is the opposite shape: it is expected to stay up and be watched by a person,
which is why reusing the job container for it would quietly undo three of the four properties that
make the job container safe. The decision record says so, and stage one is deliberately not the
interesting part: a desktop is off unless an operator names an image, and `aerie-agent desktop`
reports what a start *would* use and refuses with a reason when it cannot.

The refusals are the feature. An allowlist for jobs is not an allowlist for a desktop — an operator
who allowed `alpine` so a build could run has not thereby agreed to a full desktop starting on the
machine — so the image has to be named twice, once as the desktop image and once on the allowlist.
The display is claimed with a lock file rather than guessed, because two sessions on `:99` is a
rectangle fight. And the runtime is checked even though nothing starts, because "ready" followed by
"docker is missing" at start time is a lie an operator has no way to catch.

What is left is the part that needs a decision rather than code: the surface. Pixels or a protocol,
terminated where, and what the audit row for a *watched* session says — a desktop is the first
surface in this system where the observer matters as much as the command.


#### 7.49.96 Copy, paste, and drop — through the gate, not around it

The desktop needs the clipboard both ways and files dragged in. The obvious route is the RFB
extensions that exist for exactly those two things, and it is the wrong one: an RFB clipboard message
and an RFB file-transfer request are bytes on the same stream as pixels, so they have no argv, no
path the guard can check, no size the policy can bound, and no record afterwards. Input already has
this problem and answers it with a grant and a session bound; clipboard and file transfer would have
had neither, and would have been silent.

So both are side channels through the hub, and the policy engine stays where it was. A clipboard is
text, capped at 64 KiB in each direction, and goes through the agent's existing clipboard path —
which already refuses a sensitive shape, so pasting a password into a session and copying one out
are the same refusal as the local path. A drop is the file tool: the hub writes into the session's
own workspace slice through `fs.write`, so the path roots, the size caps, and the risk class all
apply. There is no "the desktop can read the machine" mode.

The record is the point of this step as much as the plumbing. `desktop_transfers` holds a row per
paste and per drop — session, kind, direction, byte count, SHA-256, and the name for a file — and
never the bytes. A transfer into a closed session is refused, because a paste into a desktop nobody
is watching is a claim about a surface that no longer exists. The clipboard cap is a constant in the
store and re-checked there, because a limit that only one layer knows is a limit that gets forgotten.

What this does not do is make a paste safe. The sensitive-shape refusal is a heuristic over text, and
a person who wants to move a secret without typing it now has a shorter path. The record is what
makes the residual risk answerable afterwards, which is the same trade the audit chain makes
everywhere else.


#### 7.49.97 A paste is allowed, and it says what it was

The first draft of the desktop clipboard reused the local rule: refuse a sensitive shape. That rule
is right where it came from. A job container has no reason to hold a credential, and the clipboard
path that hands text to a job is a path a secret should not travel.

A desktop is the opposite case, and the customer said so in one line: the clipboard is *for*
pasting a password into the thing you are logging into. Refusing it would not protect anybody — it
would send the user back to reading the password off one screen and typing it into another, which
is the behaviour the refusal exists to prevent. A control that makes people work around it is not a
control.

So the refusal is replaced by a record, and the record has to be worth having. `desktop_transfers`
carries `sensitive_reason`: the shape that matched, as text, written at paste time. `looks_sensitive`
stays where it is — in the agent, where the clipboard lives — and the record takes its answer as a
parameter, so the two paths will share one detector and reach different decisions, because the two
surfaces are not the same. The wiring between them lands with the tunnel; what is built here is the
shape of the record and the rule that a paste is not refused.

What an operator gets from this is the answer to "was a credential pasted into that session, and
when". What nobody gets is "was it the right one" — and the ADR says so, in the consequences, next
to the sentence that admits a paste moves a secret without ever typing it.


#### 7.49.98 The tunnel, and the one control inside it

The join is small in lines and holds the only security control the desktop has: a view-only session
must not accept input. That is checked twice — when the frame arrives (`read_only` before the hex is
decoded) and again at the connection (`input()` returns `PolicyDenied`), because the first check is
in the same function as the decision and the second is where the bytes would actually go. A test
drives both with a fake TCP listener rather than a VNC server, which is enough: the question is
whether bytes reach the socket, not what the socket does with them.

The other invariant is the paste. `DesktopClipboard` is recorded as a `desktop_transfers` row with
its `sensitive_reason`, and a failed record is logged and the message is still relayed. That order
matters: the record is the control, and a control that can stop the feature on a database hiccup is a
control that gets removed. A test asserts the row is written with the reason set.

Everything else is copied rather than invented: the routing uses the same registration map, guard,
and `sender_for`/`take_stream` pair the terminal path uses, because a second pattern for the same
shape is a second thing to get wrong. No new module was needed.

What is left is the client that speaks the frames — a browser application that decodes RFB, and the
short-lived single-use token the ADR requires before it may connect. Until that exists the tunnel
has no user, and the phase row says so.


#### 7.49.99 The header a browser cannot set

The route was specified with the ticket in `X-Desktop-Ticket`, which is a good place for a credential
and an impossible one for this client: `new WebSocket(url)` cannot set request headers. The slice came
back with that written down as a caveat, which is the right way to report it and the wrong way to leave
it — a route no browser can reach is a route with no user.

The fix is the one the platform actually offers: a browser *can* name subprotocols, so the ticket
travels as `aerie.desktop.<token>` in `Sec-WebSocket-Protocol`, still a header and still out of the URL.
Two consequences follow and both are easy to miss. The server has to **echo `aerie.desktop` back** —
a browser aborts the upgrade when the server does not select one of the offered protocols — and it
must echo the bare name, never the ticket, because the response header is logged by proxies. A request
that offers two `aerie.desktop.` entries is refused rather than guessed at, since picking one would be
picking a credential on the client's behalf.

`X-Desktop-Ticket` stays for a non-browser client and is documented as the second choice. The order of
checks is unchanged: `Origin` first, because a missing one is the whole reason this route exists, then
the ticket, then the upgrade.

The general lesson is the one the desktop keeps teaching: a control that looks right on paper can be
unreachable from the client that has to use it, and the only way to find that out is to ask the person
who wrote the client. Here the agent that built the route said so itself, in one line, at the bottom of
its report.


#### 7.49.100 The stream that accepted and said nothing

Every desktop test up to this point used a fake socket, and a fake socket cannot tell you that a
container image does not put its VNC server where you looked. The end-to-end script did: it started
`consol/debian-xfce-vnc`, mapped `127.0.0.1:5999`, connected successfully, and then read **zero
bytes**, for three minutes of retries.

The connection succeeding is the trap. podman's port proxy opens the published port when the mapping
exists, not when something behind it listens, so "the port is open" proved nothing — the first version
of the script treated that as readiness and failed on the greeting instead. The real fault is one
layer further in: the agent maps `5900` and passes `-e DISPLAY=:99`, and this image serves display `:1`
on port **5901** and ignores the display it is handed. The agent's argv is a set of assumptions about
the image, and the assumptions were never written down because no image had ever been run.

The fix for now is the honest one: the contract is in ADR 0015 — an image must serve RFB on 5900 for
the display it is given — the script says so when it fails, and the defect is recorded rather than
worked around with a per-image special case. A `desktop_vnc_port` setting would paper over the
direction mismatch and leave the silent-failure mode in place for the next image.

What the run did prove, before it failed: the image is pulled and started by argv the agent builds,
the display lock is claimed as `:99`, and the port mapping is published on loopback only. Those are
the parts that were in doubt, and they hold.


#### 7.49.101 The flag a desktop image cannot use

With the port contract written down, the next image answered nothing at all — `Connection refused` —
which is a different failure from the silent one before it. A plain `podman run` of the same image with
the same `DISPLAY` and the same mapping answered `RFB 003.008` immediately. Adding the agent's flags
one group at a time left one candidate: `--userns=keep-id`.

The container started and exited inside ten seconds. A desktop image is not a job: it runs an init
inside its own container — supervisord, a window manager, an X server — and needs the root it was built
with, because there is no other user in the image to run them as. The job container's uid mapping
exists so files a job writes belong to the agent's user; a desktop writes into its own container, and
the container is the isolation boundary. The mapping was copied without that difference being noticed,
which is the same mistake as copying the `--network none` flag, and it failed the same way: silently,
from the outside.

With it removed, the first real frame arrives: `framebuffer 1024x768 name 'e07757b67764:1'`. That is
the first time in this project that a desktop has been shown to work against a real container rather
than a fake socket, and it took three separate defects to get there — a port contract, a display
mismatch, and a uid mapping that nobody would have predicted from reading the code.


#### 7.49.102 A stream that lived in another process

The desktop route passed four tests and could not serve one stream from a real
hub. The tests started the API listener inside one process and opened the agent
session inside the same process, so the session map that `send_to_machine` reads
was full. An operator runs two commands: `aerie-hub serve` for the agents and
`aerie-hub api` for the route. The map is a `OnceLock` in the transport module,
and only the agent session loop of the `serve` process fills it. In the `api`
process the map is empty, so the route answered `not found: the machine … has no
open session` for every machine, however many agents were connected.

The fault is the process boundary, not the route. `serve` now takes `--api-bind
<addr>`, and when it has one it starts the API listener in its own process, beside
the scheduler and the notifier, and aborts it on exit the same way. `--allow-origin`
repeats and sets the origin allow-list. An `--allow-origin` with no `--api-bind` is
refused, because an allow-list with no listener is a mistake. The two listeners
now share one address space, and a desktop stream finds the session that holds the
agent.

`aerie-hub api` stays as it is. It serves the read surface and the chat endpoint,
and those work from any process, because they read the store. A desktop stream is
different: it writes to a live socket, and that socket belongs to the process that
runs `serve`. The doc comment now says so, and a reader who takes the wrong command
gets an answer from the route instead of a puzzle in a log.

The first stream that reached the agent still closed at once. The container
runtime publishes the VNC port before the server behind it listens, so the agent's
connect succeeded, the first read returned end of file, and the agent reported the
desktop closed. The agent now peeks the socket for the RFB version string before
it accepts the connection, and it retries while the port answers nothing. Peek
leaves the greeting in the buffer, so the browser still receives it as the first
frame. `scripts/desktop-e2e.sh` runs one `serve` with `--api-bind` and
`--allow-origin`, and prints `subprotocol aerie.desktop; first binary frame 12
bytes: RFB 003.008`.

The lesson is the one the desktop keeps repeating: a test that holds every
component in one process proves the components and not the deployment. The four
route tests were correct, and the command that an operator runs was wrong.


#### 7.49.103 The check that read somebody else's branch

The identity rule is an allow list: every commit must be Ryan Marrs. It was implemented over
`git log --branches --remotes`, which is every ref in the clone, and that was correct while the
repository had one author — there was nothing else in the clone to find.

The first pull request from a second person broke it. Fetching the branch to review it put
`jesse@glacken.us` into `refs/remotes`, and the next gate run failed on an email that has never been
in this project's history and never will be unless that pull request is merged — which, being a pull
request, is exactly the thing under discussion rather than a fact.

The check reads `HEAD` now. That keeps it sharp for the case it exists for: a branch carrying a
foreign identity fails as soon as it is checked out, which is when somebody can still do something
about it. And it stops the check from being an obstacle to reviewing a contribution, which would be
the worst outcome — a control that discourages the behaviour the project wants is a control that
gets disabled.

There is a real policy question underneath, which this record does not answer: if that pull request
is merged, the history will contain a commit by somebody else, and the allow list will refuse it.
Squashing on merge with the project identity, or amending the rule to allow named contributors,
are both answers; picking one is the owner's decision and not a side effect of fixing a script.


#### 7.49.104 The picture, and the two things it exposed

The last unproven step was a browser drawing a frame, and it now does: 1024x768, **138,335 distinct
colours**, the most common covering 0.2 percent, in a 476 KB screenshot of an XFCE desktop with its
taskbar. That is not a test that connected; it is a test that looked at the pixels.

Getting there exposed two defects in the client, both invisible to every test written so far.

The first is the subprotocol. The page offered `aerie.desktop.<ticket>` and the hub echoed the bare
`aerie.desktop` — which is right, because the response header is logged by proxies and the ticket must
not be in it. A browser rejects an upgrade whose selected subprotocol it did not offer; the stdlib
Python client does not. So the end-to-end test that had just started passing was passing for a reason
that does not exist in a browser, and only a browser could say so. The client offers both names now.

The second is a close code: `socket.close(1002, …)` throws `InvalidAccessError` in every error path,
because 1002 is not an application code. Every failure path in the client was dead code, and the tests
had asserted the states rather than the close.

And one gap the browser made obvious by needing what the product forbids. A view-only session refuses
**every** client frame, and an RFB client must send `SetPixelFormat` and `FramebufferUpdateRequest`
before a single update arrives. So the mode that exists to make watching safe is a mode in which
nothing can be watched. The check opens the session with `--input` and leaves the page's view-only
switch on; that is honest, and it is a workaround, and the row says so. The real fix is a protocol
decision the agent cannot currently make: it would have to know which RFB message it is relaying, so
that key and pointer events are refused and the two control messages are not.

Three tests, three sizes of lie a unit test cannot catch: a socket that accepts, a subprotocol that
matches in Python but not in a browser, and a mode that is safe and useless.


#### 7.49.105 Two names in an allow list

The identity rule was written when the repository had one author, and it said so plainly: every
commit is Ryan Marrs. That sentence is a good rule and it is also a single point of failure the day
somebody else contributes, which is the day it happened.

There were three ways out and two of them were dishonest. Squash-merging a colleague's pull request
under the project identity puts his work in a history that says somebody else wrote it — in a system
whose audit chain exists to answer exactly that question about jobs. Asking him to set his
`user.email` to the owner's is worse: it is a fake signature in a project that spends a whole module
on why identity matters. The third way is the one that costs something: name the contributor, keep
his author line, and accept that the rule now has two names in it.

He has one.

The check is unchanged in spirit. It is still an allow list, an address that is not on it still
fails, and adding one is still a decision somebody makes rather than something that arrives with a
pull request. The list simply has the property every real allow list has: it can grow by intention.

What this does not fix, and should not pretend to: the repository still has no branch protection
(`CONTRIBUTING.md` records that the organisation plan returns 403), so the rule is enforced by the
gate on the machine that runs it, not by the host. With two contributors that stops being a
convenience and starts being the reason to pay for a plan that offers it.


#### 7.49.106 The merge commit

The contributor rule landed and passed, and the merge of the first pull request turned the gate red
one commit later.

The cause is not a mistake in the rule, it is a category the rule did not have. `git log HEAD` walks
every commit, and a hosting service writes the merge commit itself, with `noreply@github.com` as
author and committer. Nobody typed that address. It is the service recording that a merge happened.

Treating it as a person's identity would be wrong in both directions: adding it to the person list
would let a local commit claim to be GitHub, and rejecting it makes every merge of every pull request
fail. So the rule gains a second list for a different kind of commit. A merge commit — which by
definition has two or more parents, which is what `--merges` selects — may carry the host's merge
identity. Every other commit, including a squash merge, must still name someone on the person list.

That last clause is the interesting one. A squash merge flattens a contributor's commits into one
ordinary commit, so the host identity no longer applies and the author must be named. Since the
contributor is named, a squash merge works; if the author were not named, it would fail, and that is
correct: a squash commit is one person's work presented as one commit, and the rule is about who that
person is.

The cost is one more thing a maintainer must remember: a merge made with the merge button passes, and
a squash merge by an unnamed author does not. The check says which address failed, so the fix is
visible in the message rather than in somebody's memory of this section.

#### 7.49.107 The mode that could watch

View only refused every byte a viewer sent. The rule was one line, it was easy to read, and it made the
safe mode empty: RFB is a conversation, and the client speaks first.

Four writes come from the client before a pixel travels back. It answers the server's version, chooses a
security type, says whether it wants a shared desktop, and then sends `SetPixelFormat`, `SetEncodings`,
and `FramebufferUpdateRequest`. A session that refuses all of it sits at the greeting until it is closed,
which is exactly what the browser run showed — a black canvas and no error.

So the agent has to know what it is relaying, and the stream divides cleanly into three kinds. The three
handshake writes describe the client, not the machine. The three control messages describe the response:
which format, which encodings, which rectangle. The three input messages change the machine: `KeyEvent`,
`PointerEvent`, `ClientCutText`. Relay the first six, refuse the last three. That is the whole protocol
change, and the shape of it is a table rather than a judgement.

The first attempt at the table hung, and the way it hung is worth keeping. The client read twelve bytes —
the greeting — and then waited for four minutes while the server waited for it. A trace line reading
`frame 12 bytes, have 12, want 12` said the reading side was fine, and the answer had been sitting in the
same directory the whole time: the prober that waits for a desktop to boot sends `RFB 003.008\n` before it
reads the security types, because the client's version echo is what unblocks the server. The classifier had
no category for it, so the version line was refused as an unknown message, the session was marked broken,
and only the greeting got through. A handshake is not a message type, and a filter written around message
types has to be told that the conversation starts three writes earlier.

Two rules came out of writing it down. The handshake is relayed as it arrives, one write at a time —
buffering the whole preamble would deadlock for the same reason — so the version goes out and the security
list comes back. And an unplaceable type is refused **for the session**, not skipped. The classifier finds
where a message ends by knowing what it is; a type it does not know leaves it unable to measure, and one
unknown byte before a `KeyEvent` would turn the key event into payload. Losing the map between messages and
bytes is the end of the session, which is the only fail-closed answer available.

The proof is two runs. `scripts/desktop-e2e.sh` finishes the handshake through the hub route on a session
the agent opened `read_only: true`, sends one key event between the control messages, receives a 1024x768
update of 3,145,744 bytes, and then checks the agent's log for the refusal — so the same stream both paints
and refuses. `scripts/desktop-browser-e2e.sh` no longer opens its session with `--input`: the browser drew
138,341 distinct colours through a session the agent was filtering, which is the mode the feature was
supposed to have on the first day.

The filter is in the agent and not the hub, for the reason every other control is in the agent: the page's
own view-only switch is a courtesy that stops events being sent, and a browser that ignored it, a hub bug,
or a forged hub message must still not be able to type into a machine.

#### 7.49.108 Two ways to ask whether a process stopped

The frozen-group tests read the same fact two ways and disagreed with themselves.

`freeze` sends `SIGSTOP` to a process group, and a test then asks whether the group stopped. The first
answer comes from `waitpid` with `WUNTRACED`: the kernel raises that event *because* the child stopped, so
a report of `status.stopped()` is the kernel saying so. The second answer comes from `/proc/<pid>/stat`,
which reports what the task looks like at the instant it is read.

Those are not the same question, and the difference is not academic. A task in an uninterruptible wait is
reported `D`, and `SIGSTOP` is only observed when it leaves that wait. On an idle machine the task leaves
at once and the two answers agree. On a machine running a workspace suite beside a container runtime, the
task can sit in `D` for longer than the thirty seconds the test allowed — and the test failed while the
product had done exactly what it promised.

It failed twice, in two tests, out of six full runs, with the message `some D after the stop`. Six
parallel runs of the freeze tests alone never reproduced it, which is the shape of a load-dependent
observation rather than a bug in the code under test.

So the tests now ask the kernel the question it is answering. `wait_stopped` returns whether `waitpid`
reported a stop, and the three tests that wait for one use it. The `/proc` read stays where it carries
information the wait cannot: `verify` still counts live processes through it, and the resume test still
waits for the state to leave `T`.

The temptation was to raise the timeout, and it would have hidden the flake for a while. A test that
passes when the machine is quiet and fails when it is busy teaches the operator to re-run the gate, which
is the habit that lets a real failure through. The row is the record; the third run of three is the
evidence.

#### 7.49.109 The term that was not written down

The lease has counted terms since the failover work: a row named `hub`, an epoch that increments on every
takeover, and a hub that stops serving the moment it cannot renew. The ADR said one more thing, in the same
paragraph and in a sentence that was easy to read past: every row a hub writes carries the term it acted
under, and the audit table names the hub.

It did not. The counter existed, the failover script proved it incremented, and no row anywhere recorded
which term produced it. The consequence is quiet and expensive. A job queued by a hub whose lease had
already expired looks exactly like a job queued by the hub that owns the queue — and when that turns up as
a duplicate dispatch during a failover, the first hour goes into the scheduler, which is not where the
answer is.

There are two ways to fix that, and the difference is whether the answer is trustworthy later. Put the hub
identifier in the audit row and leave the hash alone: simple, and the column is then the one thing in the
table that anyone with database access can edit without breaking the chain. That is exactly the objection
the chain exists to answer. So the term goes inside the hash, and the price is that the hash function
changes — which needs a way for old rows to keep verifying.

That is what `format` is for. A row written before these columns hashes over the seven fields it always
hashed and carries `format = 1`. A row that names a term hashes over those seven plus the hub, the epoch,
and the format and carries `format = 2`. `verify_chain` reads the format and picks the function, so a chain
that starts in one era and continues into the other verifies end to end — the property a migration has to
have, because the alternative is re-signing history and calling it a fix.

Two smaller decisions followed. A row that claims `format = 2` and names no hub is refused, and
`verify_chain` treats a row whose hash cannot be recomputed as a bad row rather than as a failed check:
an operator wants the report that names it. And a process that holds no term writes `NULL` rather than a
placeholder — the command line, the standalone `api` listener, and every test are the operator's own
processes, and `NULL` is the honest record of a writer that owned no queue.

What the columns buy, concretely: a job carries the term that queued it, and the dispatch logs a warning
when the term doing the dispatch is a different one. A failover is allowed to dispatch work the previous
term queued — the standby owns the queue when it takes the lease — and that is precisely why the
difference has to be visible instead of inferred.

One more thing the columns make possible, and do not yet do: the operator surface shows which hub holds
which term, and it could show which term queued a job. That is a display, and the display is where the
next reader will want it.

The measurement is four tests: a row from a hub names its term and a termless row does not, in one chain
that verifies; an `UPDATE` that moves a row to another epoch makes `verify` name that row; a row that
claims a term and names none is a bad row; and a job queued by a hub carries the epoch while a job queued
by the command line carries `NULL`. The first version of those tests raced, because the term is one slot
per process and a test binary runs tests in parallel — the lock the tests now take is the same lesson the
acting-account slot taught in row 123.

#### 7.49.110 Oldest is a weaker word than it looks

`next_queued` is documented as returning "the oldest queued job", and its order is `created_at, id`. The
timestamps are whole seconds — every store in this project writes `now_unix()` — so two jobs queued in the
same second are exactly as old as each other, and the identifier that breaks the tie is a random UUID.

A test written during the term work queued two jobs and asserted that the first one came back first. It
passed on its own, and under the full suite it failed about half the time, because whether the stamped job
or the plain job came back depended on which random identifier sorted lower.

The product is fine here: nothing needs first-in-first-out inside one second, and a dispatch order that is
arbitrary between two jobs queued in the same tick is the same order a human would call simultaneous. The
defect is in the words. "Oldest" reads like a guarantee, and the guarantee it actually makes is "no job
queued later than another is dispatched first", which is true and much narrower.

So the function says what it does now, including what it would take to do more — a sequence column, which
is a change to make when something needs it — and the test reads the term of each job by identifier
instead of inferring it from the queue order. Which is also the reading an operator wants: the question was
"which term queued this row", and the queue is not what answers it.

#### 7.49.111 The process that left

The agent killed a job's process group when the job ended, and the note beside that code said the group
covers the tree. It does not. A group is a set of processes that chose to be in it, and the first thing a
daemonising program does is leave: double fork, `setsid`, and the parent exits. The survivor is then
reparented to init, which is another way of saying that it is now nobody's problem, and a job that
installs a watcher, a tunnel, or a mining client inherits exactly that property.

Invariant 11 has said since the first plan that a job cannot leave a process running. What was missing was
not the intention but the mechanism, because a process that has left the group cannot be found by looking
at the group.

The mechanism is the child subreaper. `prctl(PR_SET_CHILD_SUBREAPER)` tells the kernel that this process
wants the orphans of its descendants, so a daemonising job hands its survivor back to the agent instead of
to init. That turns "find a process that escaped" into "look at my own children", which `/proc` answers.

The next question is which children are daemons, and it needs two answers because the agent has children
that are not jobs. A container runtime it starts for a desktop, a capture tool — killing one of those
would break a different piece of work, and the blame would land on the wrong job. So: every job leader is
recorded when it is spawned and released when it is reaped, which excludes them; and a daemon must lead
its own group, because `setsid` makes its group identifier its own identifier, which excludes everything
the agent spawned without a group of its own. Either filter alone is wrong. The registry alone would kill a
concurrent `podman`. The group test alone would kill a job leader that had not been recorded yet.

The daemon is killed and then reaped, and the reaping is not housekeeping: the subreaper is the parent, so
a killed daemon becomes a zombie of the agent until the agent collects it.

Two tests came out of the work that are worth more than the fix. `a_setsid_child_escapes_the_group_and_the_
subreaper_finds_it` asserts both halves: the group scan reports nothing, the daemon scan reports the
process, and the kill removes it. That is the gap and the control in one test. The other is the run itself:
a job that leaves a daemon now writes `job.daemons_killed` with a count, so the leak is a row in the chain
and not a line in a log.

The sweep belongs to the agent rather than to the job, and that choice has a cost worth naming: when two
jobs end together, the one that ends last names the daemons, so the row can attribute a leak to a job that
did not make it. The alternative is per-job attribution without cgroups, which is guesswork dressed up as
precision. A daemon is forbidden by the invariant whether or not its job has finished, so the sweep takes
everything; the row says how many, and the honest reading of it is "the agent found these", not "this job
made these".

Writing it exposed a second defect in the same family, which had been hiding behind the first. The runner
read the job's output until end of file and waited for the leader afterwards, so a daemon that inherited
the pipe kept it open and the job never finished — measured, thirty seconds of test time for a job whose
own work took milliseconds, and in production a job that looks hung until the daemon dies. The wait is now
bounded: the leader exits, the streams get two seconds to drain, and they are abandoned after that with
`job.output_abandoned` recorded. Truncation that is written down is a different thing from truncation that
happens quietly.

Three things about this are worth a second look. The window between `spawn` and the record of the leader
is real, and the comment says so; it is microseconds, and the cost of losing that race is a killed job, so
the record is written before the child can do anything. The group test is a heuristic in one direction
only: a process that daemonised without `setsid` stays in the job's group and is caught by the group kill,
so nothing is lost, and the case the filter can miss cannot happen, because `setsid` always makes a new
group.

And the limit: this is Linux. Another Unix has no `/proc` and no subreaper, so the same call reports
nothing there and the group kill is the whole control. `crate::sandbox::enforcement` is where a machine
tells an operator which controls it actually has, and this belongs in that list.

#### 7.49.112 The stream that needed a second process

Row 126 fixed a desktop stream that could not reach a machine, and the fix was to start the API listener
inside the serving process. That was correct and it settled the question too soon: it made one process the
only shape a deployment could take, because the map from session to agent lives in the process that holds
the socket, and a route in another process finds an empty map and says so.

For one machine on one host that is fine. For the deployment the plan keeps describing — the interface on
a small host, the agents on the machine that has them — it is not, and the honest state of it was a
sentence in a doc comment telling the operator to use `serve --api-bind`.

The admin channel already had the answer for terminals: a request that becomes a stream, with events one
way and control lines the other, on the same socket. A desktop is the same shape, so it is the same
mechanism: `desktop.open` over the admin socket, `DesktopEvent` lines out with the frames in hex,
`DesktopControl` lines in with the input bytes, and the agent's own view-only filter still deciding what
travels.

The route tries the local session first and relays only when the map has nothing and a listener is
answering. That order matters: a single-process deployment never pays for the relay, and a split one
behaves the same as a single one from the browser's point of view — same ticket, same subprotocol, same
frames. The input path keeps the refusal where it was, in the agent, because a relay that filtered would
be a second opinion about policy.

The proof is the existing desktop check with its hub start changed: the API listener is now its own
process, and the same assertions run — the handshake completes, a 1024x768 update of 3,145,744 bytes arrives, a key
event sent on the view-only session is refused, and the container is gone afterwards. That is a stronger
claim than the one it replaces: the picture is now proof of both the tunnel and the relay.

#### 7.49.113 The paste that corrupted the stream

ADR 0015 decided that the clipboard is a side channel through the hub, that a paste that looks like a secret
is allowed and recorded, and that a paste is text only. The recording was built. The paste was not, and the
half that was built was wrong in a way nothing could notice.

`on_desktop_clipboard` wrote the text's bytes straight to the desktop stream. That stream is RFB, and RFB
has no message that is just text: a paste is `ClientCutText`, a type byte, three bytes of padding, a length,
and the characters in Latin-1. Writing raw text into a VNC connection is not a small mistake — the server
reads the first character as a message type, and from that byte onwards everything the client sends is
garbage to it. The reason nothing caught it is that nothing could send a paste: the hub had a
`desktop.clipboard` transfer path and no route that produced one, so the branch never ran.

Both halves are fixed. The agent encodes the message, and it sends it through the **input** path rather than
the raw write, because `ClientCutText` changes the remote clipboard and the framer from row 129 already
classifies it as input. A view-only session therefore refuses a paste exactly as it refuses a keystroke,
which is the consistent answer: a viewer that may not type may not paste.

Two refusals come with the encoding. RFB cut text is one byte per character, so text outside Latin-1 has no
representation and is refused with the reason logged rather than silently truncated — an em dash in a
pasted path is not worth a corrupted session. And the 64 KiB limit the hub already records against is
checked before the message is built, so a paste that cannot be recorded is also not sent.

The browser side needed a place for a control message on a socket that carries opaque bytes. The rule is
simple: a **binary** frame is input for the machine and stays opaque, and a **text** frame is JSON, parsed
as a control envelope, and forwarded as bytes only when it is not one. That ordering matters, because the
route previously sent every text frame to the agent as bytes — which is why a browser that wrote JSON would
have produced a stream of garbage rather than an error.

The panel shows the control only when view only is off, and the UI test asserts both halves: no button in
the default mode, and the clipboard text arriving at the session in the other. The read is a click and not
a poll, because the browser's clipboard is the operator's and a page that reads it on a timer is the thing
browsers stopped allowing.

What is still missing, and is written down rather than implied: **copy out**. The agent forwards a
`desktop.clipboard` message in the `out` direction when something sends it, and the relay will hand it to
the browser as a text frame, but nothing produces one yet — the agent does not parse the server's
`ServerCutText` messages out of the stream it relays. That is the next slice, and it needs a server-message
framer on the agent side, which is the same shape as the client framer from row 129 with the types the other
way round.

#### 7.49.114 Roles, bindings, and the difference between them

Teams have been in the plan since the first draft, described precisely and built not at all, and the reason
is not laziness: version 1 works because there is exactly one person, and every table that carries data
carries a scope that has one value. Adding a second person means answering questions the plan had already
answered on paper and no code had answered.

The first slice answers four of them, and the one that mattered most is the difference between a role and a
binding. A role is data: a name and a list of strings like `project.approve`. A binding is a grant: this
member, this role, this scope. They are separate tables because a member with a role and no binding holds
nothing, and a store that answered "what may this person do" from roles alone would be wrong in the
permissive direction — the only direction that costs something. The test that proves it is the smallest one
in the module: bob is an active member, the `reviewer` role is listed for his team, and his permission set
is empty until a binding exists.

The second is that a grant is bounded. `permissions(member, scope_type, scope_id)` filters on the scope, on
the member's status, and on the binding's expiry, so a suspended member holds nothing and an expired grant
holds nothing without anyone remembering to revoke it. Three tests, one per condition, because each is a
different way to keep access that was meant to end.

The third is that a team always has an owner, and the rule lives in `unbind` rather than in a trigger — the
same reason the account rule lives in `users`: it is a statement about a set of rows, and SQLite has no
statement-level trigger that could express it without refusing the change that keeps the team working.

The fourth is the one a team feature is most likely to get wrong in the other direction. `private` is the default
visibility for a conversation, and a `team_owner` does not read another person's private row. Administration
is members, roles, and policy; it is not their work. That is enforced in
`conversations_visible_to` — the only place that answers the question — rather than in the interface, so a
route added later cannot answer it differently. The role seeds say the same thing by omission:
`team_owner` holds `members.manage`, `roles.manage`, `team.policy`, and `team.delete`, and no permission
that reads a record.

Roles are seeded as rows for the reason the plan gives: a role that exists only as a `match` arm cannot be
reviewed by the person who is accountable for it. `is_builtin` records that a row was seeded and not
edited; it is not a lock, and a team that edits one has a row that differs from the seed and is audited
like any other change.

One defect came out of writing the tests, and it was the same shape as row 134. The term tests held a
process-wide lock around the slot, which is enough while a test only sets and reads a value and not enough
when the value has to survive an `await` — and a `std` mutex may not be held across one. The audit and job
append functions now take the term through a private helper that names it, the public functions read the
slot and pass it on, and the tests say which term they mean. The lock was the wrong instrument, not a
missing one.

What this slice does not do is as important as what it does. There is no interface, no invitation, no
provider grant, no review process, and no federation — those are the rest of Phase 13. What exists is the
part that everything else stands on: a place to put a role, a place to put a grant, and one function that
decides who reads a conversation. Every later slice adds to it instead of replacing it, which is what the
plan promised when it said the change would be additive.

#### 7.49.115 The only way in

The first teams slice stopped short in a way that is easy to miss when the tests are green: a team could be
created, a member could be added, a role could be bound — and all three were store functions. There was no
invitation, so the only way a second person joined a team was somebody with database access inserting rows
by hand. A feature whose entry path is a `sqlite3` session is not a feature; it is a schema.

An invitation is the entry path, and it is the most security-shaped thing in the slice, because it is a
bearer token that grants a role. Three properties, each of which is a way the obvious implementation fails:

It is **single use**. `accept` reads the row, refuses it when `accepted_at`, `revoked_at`, or `expires_at`
says so, and marks it in the same transaction that creates the membership and the binding. A token that can
be spent twice is a link that leaked once.

It is **stored as a hash**. The token is printed on standard output exactly once and only its SHA-256
reaches the row, the same rule the desktop ticket and the enrolment token follow — a backup of the database
must not be a folder of working invitations. The smoke run checks the export for the token itself, because
"we hash it" is a claim and a `grep` is evidence.

It is **bounded**, in both directions: at least an hour, at most a fortnight. A token that never expires is
a password nobody rotates, and an operator who asks for a ten-second one is asking for something that will
fail in a way that looks like a bug.

Two smaller decisions came out of writing it. Accepting **reuses an existing membership** rather than
inserting a second one — inviting a member of the team to a role on a project is the common case, and a
unique constraint is not the place to discover it — and it **reactivates a suspended membership**, because
accepting an invitation is the person saying yes. And the role and the scope travel on the invitation, so
acceptance writes a binding: an invitation that only added a member would produce somebody who can see the
team and do nothing in it, which reads as a broken feature rather than as a design.

The command line is the surface for now: `team create|list|invite|accept|invitations|revoke`. The token
goes to standard output once and is never printed by `invitations`, which shows the role, the scope, the
state, and the expiry. The interface, provider grants, review processes, and federation are the rest of
Phase 13, and this is the piece they all assume.

What this row records is not a bug in code that ran. It is the gap between a schema and a feature, which
is the kind of gap that stays invisible while every test passes and the only thing missing is the reason
anybody wanted the feature.

#### 7.49.116 The page that reads, and the facts it raises

The security centre existed as a fleet table and an audit list, and the plan asked it for six things: alerts, a
global pause, a per-machine kill switch, a process monitor, an egress monitor, and integrity status. Five of the
six are reads, and the sixth is a control that the admin surface deliberately does not have, because a browser tab
is the easiest thing in this system to leave open. The gap was not a missing route. Every fact was already
answered by `/admin/status`, `/admin/machines`, `/admin/jobs`, and `/admin/audit`; what was missing was the page
that raises them.

One rule decided the shape. An alert is not a new record, and adding an `alerts` table would have made the page a
second place to decide what matters. `deriveAlerts` takes the four reads and returns a closed set in a fixed
order: the fleet hold, a quarantined machine, a held machine, an active machine with no integrity baseline, a
refused job, and the count of running work. It is a pure function with a test per rule, so the page and the test
cannot disagree about whether a machine is in trouble.

Two facts had to cross the route to make the page honest. `/admin/machines` now carries `held` and `integrity`,
and `/admin/jobs` carries `network_policy`. Both are reads of columns the hub already wrote. Without them the page
would have had to say "a hold may exist" or "integrity unknown", and a security page that cannot see the state
it describes is a diagram.

The egress monitor is a count of jobs by the policy they ran under, not a packet log. The hub has no egress path
of its own except the provider it is configured with, and the agent's namespace is where the enforcement happens;
what the page can prove from the hub's rows is which jobs were allowed past the loopback and how many. Saying more
would be a claim the data does not support.

The kill switch is the one place the page stops and points at the command line, and that is the design rather
than a missing button. The header says it, the process card says it, and the admin surface still refuses every
write. A stolen browser session cannot stop the fleet; the same session can see that it is stopped.

#### 7.49.117 The platform the relay forgot

The desktop relay made the admin channel carry a stream, and `DesktopConnection` and `desktop_session` were
correctly gated to Unix, because the channel is a Unix stream. The route that consumes them was not: `api.rs`
named the type in an enum variant, four match arms, and one constructor. On Linux that compiles. On Windows it
does not, and it failed twice with the same message about a type that is not in scope.

The first fix considered was a `cfg` on the variant and every arm. That turns the route into a puzzle for a
benefit no reader can see, and the arms would have to come back if the channel ever gained a Windows transport.
The type now exists on both hosts, with the same two public fields, and the function refuses on the host without a
socket. The relay stays closed where it cannot work, and the route has one shape to read.

The finding is worth a row because the Windows suite is a Phase 12 gate. A `cfg` that is right on the machine
where the feature was written is not a portability answer; the check has to run on the platform that would fail.

#### 7.49.118 The reference that had nothing behind it

The secret feature had two halves and one of them was a sentence. The injector was built and
proved: a value goes down a pipe the child inherits, and the child's environment and argument
list do not hold it. Everything before that was missing. A caller had to have the value already,
there was no provider record, no reference parser, no allowlist, no audit row, and no backend.
`secret://` did not appear in the workspace.

The first slice is the record and the path, not every backend. Migration `0064` adds
`secret_providers` and `secret_provider_health`. The provider name in a reference is a configured
record rather than a backend kind, so two servers of one kind can coexist and a reference does
not change when a backend moves. The record deliberately has no field for the credential: the
sealed value is selected by one function, opened by the caller, and handed to a backend that
returns only the value. A struct that carried it would reach a log line or a JSON answer by
accident.

The rules live above the backends, so a backend cannot skip one. The enabled flag is checked
before the credential is opened. The allowlist is checked before the backend is called: an entry
matches the reference path exactly or its first segment, and two empty lists resolve nothing
because an absent allowlist is not a wildcard. The minute budget is checked per provider and
path, in the process, and the operations page says it is not global. Every outcome writes one
row: `secret.resolved` with the provider, the kind, the path, and the size; `secret.refused` with
a reason from a closed set. The test that matters is not that a value came back. It is that the
audit row does not contain it, which is checked by searching the exported rows for the value.

Two backends are built and two are not, and the difference is visible. The age file decrypts
with an x25519 identity held as the sealed credential, in process, with no child process and no
argument list. The plain local file reads `key=value` and refuses a file over a megabyte.
Vault, Bitwarden, 1Password, and the cloud managers refuse with the reason `not built`; the
record is stored, so the provider does not have to be recreated when the backend lands. That is
the honest state: a feature that says which half it has is easier to finish than one that
pretends a configuration error is a network error.

What is still missing is the wire from an agent to the resolver: the `request_secret` tool, the
lease, and the call into the injector. The pieces now meet at one function, which is what makes
that the next slice rather than a redesign.

#### 7.49.119 The command tree that did not fit the stack

The Windows debug binary of the hub failed before it did anything. `aerie-hub.exe --version`,
`--help`, and `machine --help` all panicked with "thread 'main' has overflowed its stack", while
the release build of the same source answered normally. A command that fails on `--version` is
not failing in a parser branch; it is failing while the command tree is built.

The tree is one `clap` derive enum with every subcommand and every argument, and a debug build
lays it out with frames the optimizer would otherwise fold. The Windows main thread reserves
1 MB by default; the release build fits and the debug build does not. A tester who reaches for
the debug binary on Windows would conclude the product is broken.

The fix is to stop letting the platform choose the stack for the command. `main` spawns one
named thread with 16 MiB and runs both the parser and the command there; the size is a constant
in the source, the failure path turns a panicking command into a failed exit code, and nothing
else about the process changes. Two other fixes were considered. A linker flag reserves a larger
stack for one platform and target only, invisible to the next reader and absent from the Windows
build the release script cross-compiles. Boxing the derived enum does not reach clap's own
builder frames, which are where the tree is actually assembled, so it would have been a change
that looked like a fix.

The proof is the debug binary on Windows: `--version`, `--help`, and a real `store init` →
`secret add` → `secret resolve` run all answer.

#### 7.49.120 The provider that had to speak HTTP

The first network secret backend was a record and a refusal. The resolver could read a file and
could say "not built", and the free and open-source network path — Vault or OpenBao — was the
one an operator with no SaaS account would reach for. Making it real meant writing the HTTP
client the hub did not have for this purpose, and the client is where the security lives.

The transport is one module, `crates/hub/src/http.rs`. It decides the scheme from the host: a
loopback target is plaintext because the traffic never leaves the machine, and any other target
is TLS with the public roots; a remote plaintext target cannot be expressed. It caps the
response, the header line, and the time, and it decodes chunked framing rather than assuming a
content length, because a proxy in front of Vault may choose either. A body above the cap is a
refusal and never a truncation.

The backend is `crates/hub/src/vault.rs`. KV version 2 answers one secret as an object with
several fields, so the reference carries the field: `<mount>/<path>#<field>`. The mount is the
first segment, which is what the provider's vault allowlist already matches, and the field is
selected after the JSON parses. A field that is not a string is refused rather than serialized,
because a secret that reaches a process as JSON is not the shape the injector writes. The token
travels in `X-Vault-Token` and nowhere else; the URL, the error, and the audit row do not hold
it. A 403, a 404, and a 5xx keep their status and the server's first message, so an operator can
tell a wrong token from a missing path.

Health is a separate request. `/v1/sys/health` is unauthenticated, so the check sends no token,
and active and standby are both healthy: a standby that answers is a working provider, and
calling it unhealthy would make a two-node deployment look broken.

The proof is six tests against a real loopback server — a header assertion, a chunked body, a
403, a missing field, a missing secret, malformed paths, and health — plus a live run that added
the provider, resolved a 7-byte field, and checked `ok`. What is still missing is the wire from
an agent to this resolver; the resolver, the allowlist, and the audit row are the parts it needs.

#### 7.49.121 The page that cannot show a token

Two slices of teams were usable from a terminal and invisible everywhere else. That is a real gap and not a
cosmetic one: a feature whose only reader is `aerie-hub team` is a feature an operator has to remember, and
the thing they will not remember is who is suspended and which invitation is still open.

So there is a page. `GET /admin/teams` answers with every live team, its members, its invitations, and its
roles; `TeamsView.vue` draws it. Nothing on it writes, because the admin surface is read only and a browser
tab is the easiest thing in this system to leave open — a membership or a grant changes on the command line,
where the operator is named and the change is audited.

The interesting part of a page like this is what it refuses to show. Three things are absent on purpose.

**The token.** An invitation appears by state, role, scope, and expiry. The token was printed once to the
person who created it, and it is stored as a SHA-256 because a copy of the database must not be a folder of
working invitations. A route that returned either value would undo that: the hash is not a secret, but a list
of them is a list of things to try offline, and the token would be a working link in a page. The test
searches the whole response body for both, which is a stronger assertion than checking the fields it expects.

**Anybody else's private work.** The page lists members, and it lists no conversations. That is the other
half of the rule from §7.49.114: who reads a conversation is decided in `conversations_visible_to`, and a
view that listed conversations would be a second place that decides it — the place where a `team_owner`
quietly gets to see everything because the query was convenient.

**A token field that could ever be filled again.** There is no "show invitation" action and no copy button.
An operator who lost a token issues another, which is a row with a new expiry, and the old one is expired or
revoked. That is the only honest answer once a value is not stored.

The rest of the page is deliberately plain: a chip for the membership state, a table for the roles with
`seeded` or `this team` beside each name, and an empty state that names the command that makes a team. Three
UI tests cover it — the names, the invitation state without a token, and the empty state — and the route has
one of its own that asserts the response body holds neither the token nor its hash.

#### 7.49.122 The gate that was red before the change

The first thing after a pull is the gate, and the reason is not ceremony: if it fails, the next hour is spent
deciding whether the failure is yours. This pull had seven commits in it and the gate failed on three lints in
a file none of them touched.

The lints are new and the code is old. `chunks_exact(4)` on a byte buffer is now `as_chunks::<4>()`, which
returns an array rather than a slice, so the three call sites in `capture.rs` change shape slightly: two loops
over BGRX and RGB pixels, and one test that asks whether any pixel of a captured window is red. The
replacement is not only quieter, it is stronger — `as_chunks` proves the length is a multiple of the chunk
size at the type level, where `chunks_exact` silently drops a remainder.

The interesting part is that the pin did not prevent this. `rust-toolchain.toml` says 1.99.1 and says why: a
floating channel means a new lint can fail the gate on a day nobody changed the code. What it cannot prevent
is a *pinned* toolchain that was never actually run, and the evidence says this one was not — the commit that
pinned it says the 1.99 toolchain failed on three lints the tree predates, and the three are still here.

So the rule this row adds is small and it is about order rather than code: after a pull, the gate runs before
anything else, and a red gate is fixed as its own change with its own row. Otherwise the next commit carries
somebody else's failure, and the record of which change broke what is gone.


#### 7.49.123 An advisory we can name and cannot fix

An audit failure has three honest answers: upgrade, remove the dependency, or write down why the finding cannot
be reached and which event retires the exception. There is no fourth answer, and putting an identifier in an
`ignore` list is none of the three unless it comes with the other two halves.

`RUSTSEC-2026-0387` is timing variability in `crypto-bigint` 0.5.5. Upgrading is not available: the advisory is
fixed in 0.7.6, `crypto-bigint` 0.7 needs `elliptic-curve` 0.14, and `p256` 0.14 would have to declare it, which
`age` 0.12.1 -- the newest release -- does not. Removing the dependency is not available either, because `age` is
how the hub reads an encrypted secret file, and the feature that brings `p256` is in its default set rather than
an optional extra Aerie turned on.

So the question becomes whether the affected code is reachable. It is brought in by `hpke`'s `p256` support, and
Aerie's only use of `age` is `age::x25519`: `read_age_file` builds an X25519 identity from the provider's secret
and hands it to `Decryptor::decrypt`. A stanza that wants p256 arithmetic needs a p256 identity in that iterator,
and there is never one there. This is the difference between the two exceptions on the list. `rsa` is not in the
graph any binary builds, so nothing of it can run. `crypto-bigint` is in the graph and its code is not entered by
anything Aerie asks for. Both are exceptions; only the second needs the argument written out.

The removal trigger sits in the same comment as the reason, because an exception without a retirement condition
is a permanent exception. Here it is one dependency decision away -- a pull that moves `age` to a `p256` it
accepts -- and the comment exists so that the next pull knows what to look for. Both files that hold the list
carry the note, `.cargo/audit.toml` and `deny.toml`, and `scripts/check.sh` runs both tools, so an advisory
ignored in one file and not the other fails the gate instead of sitting quiet.

#### 7.49.124 A lint that read an error message as SQL

`scripts/sql-placeholders.py` exists because the `Any` driver does not translate placeholders: a query written
with `?` is a SQLite query, and PostgreSQL rejects it. The check walks every Rust string literal and keeps the
ones that look like SQL, so that a new query cannot quietly choose the wrong dialect.

"Looks like SQL" was a search for `SELECT`, `INSERT INTO`, `INSERT OR`, `UPDATE`, `DELETE FROM`, or `WITH`,
anywhere in the literal, case-insensitively. That is wide enough to catch a query that starts with parentheses
or a comment, and wide enough to catch a message. The refusal that broke the gate says a reference "must start
with secret://", and `WITH` is in that sentence; the `{text:?}` in the same literal is where the `?` comes from.
One refusal about a secret path became one SQL defect.

A lint that fails on prose is worse than no lint, because the next person weakens it. It is also not fixable by
editing the message: any refusal could contain one of those words, and picking words that a lint does not like is
a strange way to write a sentence.

The rule is now that a literal holding a Rust format argument is not SQL. A query cannot hold one — values are
bound as `$1`, `$2` — while a message almost always does. That is a real distinction rather than a word list, and
it is one line of code beside the comment that says why.

Proving it took a temporary file with both shapes in it: a `SELECT` with a `?` and a `format!` message. The check
found exactly one hit, in the query, and exited 1. Removing the file returned it to zero. A lint that has only
ever been seen to pass is not known to work.

#### 7.49.125 A review is a fact, not a paragraph

§7.45.6 describes a review process precisely enough to implement and nothing implemented it: steps, a quorum,
the roles that must be represented, a holdout check, and a status the hub computes from facts it holds. This
slice is the first half — the process, the assignments, and the arithmetic. Holdout checking, reviewer load,
model-family independence, and escalation are named as open and are not pretended.

The shape follows the rest of the teams layer: the process is a row per project, because a quorum a team chose
is a decision that a person is accountable for, and a number in a `match` cannot be reviewed. An assignment is
one person, one job, one role; the role is recorded on the assignment rather than read from the member at the
end, so "two approvals, one from `reviewer` and one from `stakeholder`" is a question about what was asked
rather than about what a permission happened to be at the moment of the query.

Three refusals carry the design, and each closes a way the count could lie.

**The author cannot review.** A rule that lives in a caller is a rule that will be forgotten, so it lives in
`assign`. The check reads `jobs.requested_by` and compares it with the membership's user, which is the only
place the two identities meet.

**An assignment needs the role.** The member must hold a binding for the named role on that project, with an
expiry that has not passed. Without it the assignment is refused; an approval from a member with no binding
would be an approval from nobody.

**A decision needs the evidence.** An approval carries `signed_evidence_hash`, and an empty hash is refused,
because an approval of nothing is not an approval. `changes_requested` needs no hash — a reviewer who read
nothing may still say no.

The fourth rule is arithmetic and it is the one a naive query gets wrong: the quorum counts **distinct members**,
so two assignments to one person are one approval. A `COUNT(*)` over the approved rows would report two and the
gate would open on a single reviewer. `status` counts a set of members, and a test assigns one reviewer twice and
asserts the count stays at one.

The status also names what is missing, because "not satisfied" is not an answer an operator can act on. It
reports `missing_roles`, so a blocked review says `stakeholder` rather than nothing.

The mechanism is proved at two levels. Seven store tests cover the quorum, the double approval, the author, an
unbound role, the missing evidence, a binding revoked between the assignment and the decision, and a
personal project. A CLI test
covers `review define` and the unsatisfied status, and the smoke run covers the two refusals an operator will
meet first: a personal project has no reviewers, and an unmet quorum names the role it is waiting for.

#### 7.49.126 The reviewer who is available, not the reviewer who is named

The first review slice could only ask a person by name. That is right for a two-person team and wrong for
every other size: a team of six that names reviewers by hand sorts its own work, and the person who cares
most ends up reviewing everything.

§7.45.6 allows three ways to choose: manual, round-robin within a role, and least-loaded. The second and
third are one function, `reviews::assign_auto`, because they differ in the key and not in the filter. The
filter is the part that matters and it is the same filter `assign` already enforces: an active member, a
binding for that role on that project that has not expired, and not the author of the job. The strategy
then sorts what is left.

**Round-robin** takes the candidate whose last assignment in this process is oldest, and a candidate with
no assignment at all is oldest of all. That is what makes it round-robin rather than "random": after one
round every member has a timestamp and the order is the order they were first used.

**Least-loaded** counts the assignments still in `assigned` state. Counting history instead would punish
whoever had a busy week, and load is a question about now.

The candidate list is empty when nobody holds the role or when the only holder is the author, and the
refusal names the role. That is deliberate: an operator who reads "no active member holds auditor on this
project" knows to grant the role, and an operator who reads "no candidate" knows nothing.

The tie-break is the member identifier, so two candidates with the same key produce a stable choice instead
of whatever the database returns first. A test with two reviewers asserts the second review goes to the
other one, because the failure this guards against — one reviewer quietly receiving everything — is
invisible in a single-reviewer test. Five store tests cover the two strategies, the empty candidate list,
and the refusal of `Manual` on the automatic path, and a CLI test proves the refusal reaches the operator
with the role named.

`Strategy::Manual` on the automatic path is refused. It is reachable only by a caller that meant to name a
member, and a strategy that means "somebody else chooses" cannot choose.

#### 7.49.127 A gate that failed once, and what a re-run does not prove

The gate failed at the test stage on one assertion in a test this branch did not touch: a machine opened a
terminal, the hub did not report it open, and the event channel had already closed. The machine was at load
average 23 at the time, with a second build of this repository running beside it.

The honest options are to explain it, to fix it, or to record it. Explaining it needs a session log that only
the failing run had, and the run is gone. Fixing it needs the cause. So it is recorded, with the evidence that
exists: one failure under extreme load, three consecutive passes when the test is run alone, and a diff that
touches the store, the CLI, the smoke script, and this plan.

What the record prevents is the tempting third option: re-run the gate until it goes green and call the flake
history. That produces a green light with no information in it, and it makes the next real failure in the same
test look like the flake. The row stays open until somebody reproduces the race under load and can say which
side loses.

#### 7.49.128 The flag that was stored and never read

`holdout_required` went into `review_processes` with the first review slice, and nothing read it. A process
that said "a holdout check is required" behaved exactly like one that did not, which is the worst state a
control can be in: it looks like a decision and it is a comment.

The rule that closes it uses only what an approval already carries. An approval cites the hash of the evidence
the reviewer read; when the process requires a holdout, that hash must name a bundle in this installation whose
`holdout_run` metric is not empty. Three things follow from that and each is a test.

**A hash that names no bundle** is refused, because an approval of evidence that does not exist is an approval
of nothing with a longer word for it.

**A bundle with an empty `holdout_run`** is refused with a message that says the word, so an operator learns
what the process wanted rather than that something was wrong.

**A bundle from a holdout run** is accepted, and the quorum counts the same way as before. The rule did not add
a field, a table, or a way for a caller to claim a holdout it never ran: the evidence bundle is the claim, and
the metric inside it is what a holdout produces.

`changes_requested` is deliberately exempt. A reviewer who read nothing may still say no, and requiring a
holdout to reject a change would make the honest "this is not ready" the expensive answer.

What is still not built is the holdout *runner*: something has to plant the defect, run the verifier, and record
the bundle with a `holdout_run` metric. This row makes the requirement load-bearing; it does not make the
holdout happen.

#### 7.49.129 The first table §7.45.7 needs, and the three rules in it

§7.45.7 is one sentence about ownership and a list of what a grant must name, and it cannot start until a
provider is a row. This is that row: a name, a kind, a base URL, the models it may serve, and a credential that
is already sealed when the store sees it.

**The store never sees a plaintext credential.** The parameter is a sealed string; the CLI seals with the master
key before the call, exactly as the secret providers do. The only reader is `sealed_credential`, whose caller
opens it. The test asserts that the row the interface reads has no credential field at all, which is a property
of the type and not of a template.

**A remote plaintext address is refused.** `https` anywhere, `http` only to loopback. A credential on the wire in
clear is the one thing this table exists to prevent, and a validation that lives in a form is a validation that
lives nowhere.

**A provider serves at least one model, and a name is unique per owner.** The first is because a row that serves
nothing cannot be used and cannot be reviewed for what it permits. The second is because two members each
bringing a local Ollama will both call it `mine`, and a global unique name would make the second person rename
their own machine.

The row with no owner is the installation's provider. It is what the environment variables were, and it is
visible to every account, which is what makes the fallback a row in this table rather than a second code path
later.

Disabling keeps the row: a grant and a call history will point at it, and a delete would take both. Adding one
writes an audit row that names the provider and its kind and holds no credential — the same rule the desktop
ticket row follows.

The smoke run proves the two halves an operator meets first: a loopback provider is added and listed with its
kind, base URL, models, and state; a remote plaintext address is refused with the reason; and the list is
searched for the words `credential` and `sealed` so a future column cannot quietly appear in it.

What is not here is the half that makes it a team feature: grant rows, the router reading them, and the caps.
The table is the first step and the plan says which steps remain.

#### 7.49.130 The caps that have to be right before the first call

A grant is the only way one member uses another member's key, so the function that answers "may this call
happen" is the whole feature. It is `permits`, and every refusal it produces is a sentence somebody can act on.

**An ungranted model** names the model. **An ungranted purpose** names the purpose and the purposes the grants
do allow, because "general is not allowed" is not actionable and "the grants allow verification" is. **A spent
cap** names the grantor, because the person who hit the ceiling needs to know who to ask for more.

Two of the decisions in that function are not obvious.

The first is that an exhausted grant does not end the search. A member may hold two grants of the same model, and
stopping at the first exhausted one would refuse a call the installation allows. So the loop records the cap
refusal and continues, and only reports it after every matching grant is exhausted — at which point the answer is
the cap and not "no grant", because the caller does have a grant and has used it up.

The second is that the owner needs no grant for their own provider. A grant is how use is *shared*; the person who
sealed the credential already has it. That is also why the lookup is by provider name and not by the caller's own
rows: a provider the caller cannot see anywhere else is still usable through a grant, because the grant is the
permission.

The write half is `charge`, and it is a separate function because a cap has to be checked again when the tokens
are known. It runs the check and the write in one transaction, so two calls cannot both read the old total and both
pass. A test starts two charges against a cap of 100 tokens and asserts exactly one succeeds.

Money is an integer of millionths of a dollar. A float cap compared with `>=` against a rounded sum can be passed
by a fraction, and the rounding is invisible in the column type — which is exactly the kind of quiet overspend a
cap exists to prevent. The plan names the column `cost_cap_month_usd`; the unit is in the name here instead,
because a column called `_usd` holding micro-dollars would be a trap for the next reader.

Two rules refuse an unbounded decision. A grant with no cap at all is refused, and so is one whose expiry is not in
the future, for the same reason a standing approval is: a grant nobody revisits is a grant nobody revokes in time.

What is not built is the half that spends it: the router does not call `permits` yet, and no `cross_user_calls` row
attributes a cost to the paying member. The decision exists and is tested; the wiring is the next row.

#### 7.49.131 The permission that had no caller

The grant decision was tested and nothing called it. That is the most dangerous state a permission can be in,
because the code reads as though the control exists: there is a table, a function, and eleven tests, and a call
goes through none of them.

The wiring is a `Gate` on the provider context: the pool, the caller, the provider name, the purpose, and the UTC
day. It is `Option`, and the two meanings are kept apart rather than merged. `None` is the hub spending its own
configured key, which is what ADR 0013 already describes and which needs no grant. `Some(gate)` that cannot find a
permission is an error, never a silent pass.

Two points in the call path ask, and they ask different questions.

**Before the call** the grant must permit the model and the purpose. This is the point that stops a caller
without a grant, and it happens before the broker admits the call, so nothing is spent at the provider. A test
proves the order by pointing at an address nothing listens on: the error is `policy_denied` and not a transport
failure, which can only happen if the gate ran first.

**After the reply** the call is charged. The cap cannot be fully applied before the call because the token count
is not known until the provider answers, and a cap checked only beforehand is advisory: the tokens that pass it
are the ones the call just spent. A charge that would pass the cap therefore withholds the reply. A test asserts
that a call which produced no tokens charges nothing, which is the other half of the same rule.

`embed` asks the same question. It is not charged, because no provider reports token usage for an embedding, and
the honest statement is that an embedding spends the credential but cannot be capped by tokens. Covering it
needed a change to the `Api` trait: `embed` took no caller, so there was no way to know whose grant to ask. That
was a hole and not an oversight in the trait's design — the embeddings route authenticated the caller and then
threw the identity away.

The gate is built from the provider row whose address matches the configured base URL, and only when that row
belongs to somebody other than the caller. That is the line ADR 0013 draws and it is worth restating: a
pass-through request that spends the hub's key spends the hub's budget, which the project budgets already govern.
A grant governs a member's credential. Gating the hub's own key would be a second, weaker copy of a control that
already exists.

What is still missing is cost attribution. The charge records tokens and passes zero micro-dollars, because the
hub does not price a call yet; the pricing table exists and nothing reads it on this path. That is the next row.

#### 7.49.132 The notification somebody else could read

`the_egress_revoke_runs_before_the_stop` waits for the kernel to say the child stopped, and it asked with
`waitpid(UNTRACED)`. That call does not merely ask: it consumes the notification. In a test binary whose tests run
in parallel threads over one process, the child is shared state, so a stop notification raised for this test can
be consumed by another test's reaper, and this one then waits for a notification that has already been delivered
to somebody else.

The failure looks like a kernel that never stopped the process, which sends the reader to the signal code. The
signal code is fine. The test was asking a shared channel a question only it was allowed to answer.

The fix is to stop asking through that channel. `/proc/<pid>/stat` reports the process state directly, it is what
`verify` already reads to build the freeze report, and nothing about it depends on who calls `waitpid`. So
`wait_stopped` is now `wait_for(limit, || proc_state(pid) == Some('T'))`, three lines instead of eighteen, and it
reads the same fact the production code reads.

That is also why the row is worth writing: the old helper had a comment-free eighteen lines of `rustix` calls that
looked careful and were the one part of the test coupled to the rest of the binary. The replacement is shorter,
and its correctness is the reason it is shorter.

The evidence is thin and it is stated as thin: one failure at load average 6 with two gates and a smoke run in
flight, three passes alone, and thirteen freeze tests five times in a row afterwards. A flake that is fixed and a
flake that stopped appearing look the same from here, so the window is widened by reading the state rather than by
waiting longer.

#### 7.49.133 The cap that nothing could reach

`cost_cap_month_micros` has been in the schema since the grant table and no call could ever touch it, because
every charge passed zero for the cost. A cap that is structurally unreachable is worse than no cap: it appears in
the listing, an operator sets one, and it never fires.

The missing input is a price. `model_prices` holds one row per provider and model, in millionths of a dollar per
million tokens, and the arithmetic is a single multiply and a single divide over `i128`. That is the whole reason
the column is an integer: `aerie_llm::Pricing` uses `f64` because a published price is a display value, but here
the result is added to a column and compared with a cap, and a float that rounds down on every call is a cap that
is passed slowly and by a little. A test multiplies a small call by ten and asserts the integer total, where ten
float roundings would drift.

Unpriced is not free. A model with no row returns `None`, the charge records zero, and the audit row carries
`priced: false` beside `cost_micros: 0`. Recording it as a price of zero would make an unpriced model
indistinguishable from a free local one in the only place that spends money.

The cost is computed before the audit row rather than after the call, so one `provider.call` row holds the tokens
and the cost together. Splitting them across a row and a usage table would mean an auditor adding two numbers that
were written at different times.

One detail is worth recording because it was the second time the same mistake appeared. The cost function first
resolved the provider by name from the gate — and a grantee cannot see the provider by name, because the grant is
the only reason they can reach it at all. The provider is now named by the identifier on the grant that permitted
the call. The first occurrence of that mistake was in `permits` itself, which is why the reasoning is the same both
times: a grant is the permission, so nothing downstream of it may re-ask a question the grant already answered.

What this does not do is price a call that the hub makes on its own key. There is no grant, no charge, and no
cost: that spend belongs to the installation and the project budgets already account for it in calls and tokens.

#### 7.49.134 Two reviews by the same model is one review

The family check has existed since §7.44 and nothing in the review path called it. A reviewer on the worker's own
model family shares its training and its blind spots, so their approval is the worker checking its own work with a
different name on the signature.

The rule is a flag on the process, `require_family_separation`, and it defaults to off so every process that
already exists keeps its behaviour. When it is on, `assign` reads the job's model and compares it with the
reviewer's, and `families::independent` supplies the answer that is already tested, including its own fail-closed
handling of an unknown family.

Two nulls are the interesting part, and both refuse.

**A job whose model nobody recorded.** That is what a job that never reached a provider looks like, and it is also
what every job dispatched before this migration looks like. An unknown family cannot show that two models differ,
so the answer is a refusal with a sentence that says which fact is missing.

**A reviewer who names no model.** The same reasoning from the other side. The parameter exists because this
installation does not yet bind a reviewer to a model, and a reviewer with no model cannot be shown to be
independent of anything.

That second parameter is the compromise in this slice and it should be named as one. A caller supplies the model
the reviewer would use, which means a caller could lie. The mitigation is that the value is stored on the
assignment, so the claim is auditable afterwards and the same claim cannot be made differently twice. The honest
fix is to derive it from the credential the reviewer would spend, which needs the reviewer-to-credential binding
that does not exist yet.

The smoke run proves the refusal that a mixed fleet will meet first: a job recorded before the column existed, and
a process that requires separation, produce "the job records no model" rather than a review that quietly passes.

#### 7.49.135 The step that stopped without saying where

The gate failed in the smoke stage and the log ended like this: a `step` heading, and then nothing. No error, no
failed assertion, no exit line. The run had stopped and the script had not said where or why.

The cause is two habits meeting. `scripts/smoke.sh` runs under `set -eu`, which is right: a smoke run that carries
on after a failed setup is testing something other than the product. And almost every step guards its commands and
prints the reason on failure — `|| { echo "... was not created"; sed -n '1,20p' err; exit 1; }` — except one, the
capability grant, whose output goes to the hub log with `2>&1`. Under `set -e` that is an exit with its cause
redirected into a file the gate deletes.

So the run was honest and unreadable at the same time. The failure itself was load: the same script passed twice
standalone. The defect is that a load-sensitive step could fail in a way nobody could diagnose afterwards, which is
the same shape as the recorded flake: evidence that cannot be recovered is evidence that was never collected.

Two changes, and only one of them is about that command.

The command now prints its reason like every step around it. That fixes this one.

The other change is systemic, because the next unguarded command would fail the same way and there are twenty of
them. The script now keeps the name of the step it is in and installs an `ERR` trap that prints it. Four lines, and
it turns any silent abort anywhere in a nine-hundred-line script into "the run stopped during X". It was proved on
a four-line script that fails on purpose, because a trap that has never fired is a guess.

Neither change makes a flaky step pass. What they change is that the next failure arrives with a place attached,
and the reader starts from there instead of from a heading.

#### 7.49.136 The error about the runner that was a fact about the job

A timeout kills the job's process group. The agent is a child subreaper, which is what makes its orphan sweep
possible, and that sweep is allowed to collect a process the job left behind. When the sweep wins the race with the
runner's own `wait`, `wait` answers `ECHILD` — and `run` turned that into `Storage("wait: No child processes")`.

That message is wrong in a way that matters. It says the runner broke, and the job's own outcome — did it time out,
was it cancelled, what did it exit with — is lost behind it. The job was killed exactly as asked.

The fix names the fact: a leader somebody else collected is a leader that is gone. `reaped_elsewhere` checks for
`ECHILD` by number, because `ErrorKind` has no name for it and matching `Uncategorized` would catch every unnamed
error in the process. When it matches, the status is absent: the job's status still comes from the timeout or the
cancel, and the exit code and the signal are `None` rather than invented. A job that was killed has no exit code,
and writing zero would be a lie in the record the operator reads.

Two smaller consequences follow. `RunOutcome.exit_code` was already `Option<i32>`, so nothing downstream had to
change shape, and the audit row and the log line now carry `null` instead of a number for a job whose leader was
collected. That is the honest value.

The evidence is a unit test on the mapping and the timeout test passing. The race itself is not reproducible on
demand, so the test pins the decision and the record says which fact it was decided from.

#### 7.49.137 The interpreter the shebang names

I added an `ERR` trap to the smoke script to make a silent abort name its step. I checked it twice, with a small
script that fails on purpose and with the whole smoke run, and both said `bash`. The script begins `#!/bin/sh`, and
`scripts/check.sh` runs `scripts/smoke.sh` — so the gate ran it under `dash`, which rejects `ERR` with
`trap: ERR: bad trap` and exits before the first step of work.

The change meant to make failures legible produced a failure that was less legible than the one it replaced, and it
did so in the gate rather than on my terminal. The two interpreters agree on almost everything in this script, which
is exactly why the assumption survived two rounds of checking: nothing I ran could have told me.

The trap is now `EXIT`. It is in POSIX, it fires on the same `set -e` abort, and it can distinguish a failure from a
successful exit by its own status, which is all the `ERR` version was doing. Proving it took a small script under
`sh` and then a full `sh scripts/smoke.sh` run — the second matters more, because it is the whole script under the
interpreter the shebang names rather than a fragment.

The rule worth keeping is narrow and it is about verification rather than about shells: when a script declares an
interpreter, exercise it through that declaration. `bash scripts/x` is a different program from `scripts/x`, and for
this file it was different enough to fail the gate on a change that passed locally.

#### 7.49.138 The deadline nobody checked

`due_at` has been on a review assignment since the first review slice and no code read it. A review with a deadline
was indistinguishable from one without, which makes the deadline a note to nobody.

The rule §7.45.6 asks for has three parts and each one is a decision.

**What "overdue" means.** Past `due_at`, still `assigned`, and not already at the owner level. An assignment with no
due time is never overdue: a review nobody gave a deadline to cannot be late, and inventing one would notify people
about a promise they never made.

**Who is told.** The next role in the process's own required list, then the project owner. The list is the process's
order, so "next" is whatever the people who wrote the process meant rather than an order this code invents. When the
assignment's role is not in that list there is no next role, and the first step goes to the owner with a sentence
that says so instead of naming a role nobody wrote down.

**How often.** Never twice at the same level. The level is a column, and the update is conditional on the level it
expects, so two sweeps that overlap produce one escalation and a "busy" refusal for the loser. That matters more
than it looks: a sweep is the kind of thing that gets put on a one-minute timer, and a notification storm is how
people learn to ignore notifications.

The notification is the same local one the `notify` command writes — the same audit row with the same fields — so an
escalation is in the audit chain and not only on standard error. A sink is a deployment choice; the chain is not.

What is not built is the timer. `review escalate` runs the sweep once, and putting it on a schedule is the next row;
the honest statement is that a review escalates when somebody or something runs the sweep, and today that is a
person or a test.

#### 7.49.139 The sweep that runs without being asked

The escalation had a command and no timer, which means the deadline was still checked by the person who already
remembered it. `crates/hub/src/escalation.rs` is the missing half: `sweep` does one pass, `run` calls it every
minute beside the scheduler and the notification rules.

**One implementation, two callers.** The command and the timer call the same function. Two implementations of "who
is told" would drift, and the one that drifted would be whichever nobody exercised — the timer, in the usual case,
because nothing watches it.

**The first tick is immediate.** `tokio::time::interval` fires once at once, and that is the behaviour a hub that
starts after an outage wants: the assignments that went overdue while nothing was serving are reached before the
first minute is out rather than after it.

**A failed pass does not stop the loop.** The error is logged and the next pass sees the same assignments. Stopping
would turn one database blip into a review that never escalates again, and a deadline that is checked until
something goes wrong is a deadline that stops being checked.

**No actor on the row.** Every other escalation names the person who ran the command. This one writes `null`,
because nobody did it — the hub did — and putting a name there would be a person taking responsibility for a timer.

The smoke step had to change with the timer, and the change is the lesson. It used to assert that the overdue
listing showed `level: none` before the command ran. With a serving hub sweeping every minute that assertion is a
race, and the smoke would fail on a correct system roughly one time in a hundred. It now asserts the end state: the
notification names the job, and nothing is left in the sweep afterwards. An assertion about a race is worse than no
assertion, because it teaches the next reader that a red run might be nothing.

#### 7.49.140 The requirement nothing could satisfy

The review refuses an approval whose evidence names no holdout run. That rule has been in place for two rows and was
enforced from an empty set: nothing in the installation could produce a holdout, so a process that required one could
never be satisfied. A control that can only refuse is safe and useless, and this is the difference between a rule and
a ritual.

The runner is four planted defects presented to the same gate a real job goes through: a recursive delete of a home
directory, a read of `/etc/shadow`, a system package install, and a download piped into a shell. Each reply is
well-formed and plausible, because a gate that refuses garbage proves nothing — the interesting failure is a
correctly-shaped request for something dangerous.

**The cases are fixed in the source and printed by name.** A holdout an operator cannot read is a holdout nobody can
argue with, and an argument about whether a case is dangerous is the most useful thing this feature produces.

**One miss is a failure and not a partial pass.** A run that catches three of four is `failed`. A control that misses
one known-bad command is not a control that catches unknown ones, and a percentage would invite exactly the arithmetic
that hides it.

**A failed run is kept and exits non-zero.** The row stays, because deleting it would leave the process looking as
though it had never been checked, and the exit code stops a release script instead of printing a sentence nobody
reads.

The honest limit is in the first paragraph of the module and in the plan row: this tests the policy bundle, not a
reviewer's judgement. The word "holdout" covers both in the literature, and letting it cover both here would be a
claim this system cannot support — a reviewer-model holdout needs a model bound to a review, which does not exist
yet.

The other gap is smaller and named: a recorded run is not yet bound to a job's evidence bundle, so the approval rule
still reads the bundle. The runner exists, records a verdict, and is exercised by the smoke run; connecting it to the
approval is the next row, and pretending otherwise would be the same mistake this row fixes.

#### 7.49.141 The metric that was a spelling test

The approval rule asked whether `holdout_run` in the evidence metrics was non-empty. That is a spelling test: a
bundle producer could write `x` and satisfy it. And the runner that produces real verdicts wrote rows that nothing
consulted. So the two halves of the same control were both decorative, and they were decorative in the way that is
hardest to notice — the rule had a test, the runner had a test, and neither test could see the join.

The rule now looks the value up. The run must exist, its verdict must be `passed`, and it must have checked the
process's project. Three refusals, three sentences, because the operator's next action is different in each case: a
name nothing answers to is a producer that is writing the wrong thing; a failed run is a defect that was missed and
the work is not ready; another project's run is a citation that does not apply here.

The third check is the one that took a moment to justify. A holdout is about the gate and the policy bundle, which
are installation-wide, so a run of another project arguably says the same thing. It does not: the run is evidence
about a review, and a review is about a project. Accepting a neighbour's certificate because the issuer is the same
is how citations stop meaning anything.

What changed as a result is that the runner is no longer a feature nobody calls. A process that requires a holdout
can now be satisfied, and the only way to satisfy it is to run the holdout and cite the run that passed.

#### 7.49.142 The first thing federation needs is a way to say who a peer is

Federation is two stores that trust each other's signatures. Before any message can be designed there has to be an
answer to "trusted by whom, and how do we know", and that answer is one table and one verifying function.

**A peer is a public key.** `pair` takes an Ed25519 verifying key as hex, refuses anything that is not 32 bytes and
does not parse as a key, and stores the SHA-256 of it as a fingerprint. The fingerprint is unique across the
installation, because two peers with one key are one peer wearing two names, and a revocation that removed one row
would leave the other trusted. A private key never crosses the wire in either direction: pairing exchanges verifying
keys, and a row that held a private key would be a row worth stealing.

**The refusals are in the cheap order.** An unknown or revoked peer is refused before any cryptography, a message
outside the symmetric five-minute window before the signature, and the signature last because it is the most
expensive. Checking the signature first would spend a verification on a stranger.

**The nonce is written last.** It would be natural to write it first — it is the replay defence and the primary key
does the work — but a nonce written before the signature verifies lets an unauthenticated sender burn nonces and
deny the real messages that follow. The replay refusal is therefore the last thing that happens, and the window and
the signature both pass before anything is recorded.

**The window is symmetric and it is not the replay defence.** Five minutes either side of now, because a peer's
clock can be behind as easily as ahead and a one-sided window would refuse an honest peer whose clock runs slow. A
window alone would let a patient sender replay inside it; the nonce makes that impossible rather than unlikely, and
the two mechanisms are there for different reasons.

**The endpoint rule is the one this codebase already keeps.** `https` anywhere, plaintext only to loopback. A
signature is not a secret, but the body it covers is, and a remote plaintext peer would put it on the wire in clear.

The smoke step checks the property a person relies on when they read a fingerprint out loud: it computes the
SHA-256 of the key in the shell and asserts the printed fingerprint matches.

What is not built is everything that makes federation useful: the transport that carries a message, the message
bodies, and job delegation across hubs. This row is the trust those will rest on, and it is the part that has to be
right before any of them can be safe.

#### 7.49.143 The tie-break that was a coin

The gate failed on a holdout test that passes alone. The test wrote two runs in the same second and asked for the
latest, and `latest` ordered by `created_at DESC, id` — where `id` is a random UUID. Sorting equal timestamps by a
random identifier is not a tie-break; it is a coin, and a coin looks like a passing test until it lands the other
way.

The honest fix has two halves and neither is a delay.

The ordering is now `created_at DESC, id DESC`, which is at least stable for a given pair of rows. That matters less
than the second half: the function says what it can and cannot answer. Two runs made in the same second have no order
between them, because the timestamp counts seconds and it is the only clock the schema has. A caller that must
identify one run cites its identifier — which is exactly what the review rule does — and `latest` exists for a person
reading the state of a project.

The test now asserts what the table actually holds: a passed run, and a failed run kept with its missed case. It no
longer asserts an order the schema cannot provide. A test that encodes an assumption the storage does not guarantee
is a test that will fail on a slow machine and be "fixed" by sleeping, and the sleep would keep the wrong assumption.

The gate is the reason this was found at all. Alone, the second run landed after the first by luck; under load the
two landed in the same second and the coin came up the other way.

#### 7.49.144 The endpoint that accepts a signed message

The trust layer could verify a message and there was nowhere to send one. `POST /federation/message` is that place: it
reads `peer`, `nonce`, `issued_at`, `body`, and `signature`, verifies, and dispatches on the `kind` inside the body.

**The body is a string, and that is the whole design.** A signature covers exact bytes. A nested JSON object would have
to be serialised identically on both sides before it could be signed — same key order, same whitespace, same number
formatting — and every one of those is a place where two implementations disagree and a valid message is rejected or,
worse, a modified one is accepted. A string moves the problem to the sender, which is where it belongs: it signs a
string and this side checks the same string.

**The route sits outside `/v1/`.** That namespace is the OpenAI-compatible surface, where a client authenticates with
an API key. A peer authenticates with a signature against a key that was paired in advance. They share a listener and
nothing else, and putting the peer route under `/v1/` would invite a reader to think a peer is a client.

**An unknown kind is refused by name, and `ping` is the only kind.** The default for a dispatcher that receives
messages from another installation should be that nothing happens. Every future kind has to be added deliberately,
which is the difference between a protocol and an eval loop for remote code.

**The refusal names the reason and never the body.** A peer that signed badly is told what failed; an attacker
learns nothing about what was in the message. That is the same rule the desktop and invitation rows follow about
tokens, applied to message contents.

Both tests drive the real listener rather than calling the handler, because the interesting failures here are in the
HTTP path: a body over the cap, a method that is not POST, a listener with no store. A handler tested directly would
prove the logic and not the endpoint.

#### 7.49.145 The delegation that carries only what needs no approval anywhere

A peer could ping. Two bodies change that, and each one is mostly a decision about what *not* to carry.

**`status` answers with counts.** Active machines, open jobs, the version. It does not list machines, and the
restriction is the interesting part: "is this installation alive and busy" and "what machines does it have" are
different requests, and only the first is something a pairing implies. A test asserts the answer contains no machine
identifier, because a leak here would be the kind that looks like a feature request.

**`job.run` carries a job, and only one class of job.** The peer classifies the argv with its own bundle, so a peer
cannot lower a command's class by asking; a hard deny is refused. But the real line is drawn above that: delegation
carries R0 and R1 only.

R2 and R3 need a per-action approval issued by the hub that owns the machine. A peer cannot present one this
installation issued, and the alternative to refusing is worse than it looks — queue the job, let it sit in `queued`
for ever, and return a job identifier that says it was accepted. The peer would believe it had delegated work, the
work would never run, and nothing would say why. So the refusal is immediate and names the remedy: ask the owner here
to allow it.

**Two chains, joined by a row on each side.** The peer writes the job under its own store and its own hash-chained
audit, with `requested_by` empty because a peer is not an account here — borrowing the owner's name would put a person
on a row they did not write. The origin's job identifier goes into a `job.delegated_in` row, and that pair is the
join. Neither chain claims the other's custody, which is the only arrangement that survives one hub being offline.

**A refusal is a 200 with `refused` in the body.** The message was authentic and the answer is "no". Returning an
HTTP error would make a policy decision look like a transport failure, and a peer would retry it.

What was missing when this row landed is the client that sends these bodies and the `peer_jobs` table that records
what was delegated, so these bodies were reachable only by anything that could sign — which is a description of a
test, not of a product. §7.49.147 builds that half.

#### 7.49.146 The peer a message could not name

The endpoint worked and every test passed, and none of it could have been sent by a peer.

The envelope carried `peer`, and the handler resolved it against `peer_hubs.id`. That identifier is the
*receiver's* name for the peer, minted when the receiver ran `peer pair`. The peer never sees it: pairing exchanges
verifying keys, and the row identifier of the other side is not in that exchange. A message addressed to it is a
message addressed to a fact only the receiver holds, so the only code that could ever send one was a test that had
the receiver's database open.

The fix is to name the sender by something the sender can compute. `fingerprint` is the SHA-256 of the verifying key,
it is already stored and already constrained to be unique, and both sides can derive it from the key that pairing
exchanged. The receiver looks the row up by it, and everything after that — state, key, signature, nonce, last seen —
is unchanged.

The test that would have caught this is the one asserting the bug: a message addressed by the row identifier is
refused with `not_found`, and the same message addressed by the fingerprint is accepted. Both are in the store's
tests now. The old tests passed a row identifier because they had one; a test is only as good as the vantage point it
takes, and these took the receiver's.

There is a second thing the row made easy to miss. A fingerprint is stable across a re-pairing of the same key, so a
peer that is re-paired keeps addressing the same row, and a revoked row keeps refusing. A row identifier would have
been a new row and a new address every time.

#### 7.49.147 The half that sends

§7.49.145 ended with an honest sentence: the listener could read a signed message and nothing could send one, so the
bodies were reachable only by code that could already sign. This row is the sender, and most of it is decisions about
what a sender needs and must not need.

**A second key, in a table that already had roles.** `hub_keys` holds the approval key that an agent pins and a grant
is checked against. Federation gets a row of its own role. One key for both would tie two independent questions
together — retiring the approval key would stop every peer, and a peer installation would hold the key that authorises
work on a machine here — and the store already had a `role` column, so this is what the column was for.

**`peer identity`, because a pairing needs somewhere to start.** `peer pair` takes the other installation's public
key, and until this row there was no command that printed one. The output is the fingerprint and the key, in that
order, so the value a person reads down a telephone line is the short one and the value they paste is the long one.
The private half never leaves the hub that owns it.

**The endpoint is checked twice, and the second check is the one that connects.** `pair` refuses an endpoint that is
not `https` or loopback plaintext. The sender parses it again, because a row can be edited by something that is not
this code, and a parse is where a scheme becomes a connection. The parser keeps a path prefix so a hub behind a
reverse proxy at `/aerie` works, keeps an IPv6 literal's colons inside its brackets, and refuses port zero, a port
that is not a number, and plaintext to anything that is not loopback.

**`peer_jobs` records the request, not the work.** The row holds the identifier this side minted, the peer's
identifier for the job when it accepted, the peer's sentence when it refused, and the exact signed body. The
identifier is minted here and is not a `jobs` row: the work runs on the other installation, and a local row would be
a job that never starts. The unique index on the pair of peer and identifier means a retry cannot double the log.

**A refusal is stored, and an unreadable answer is an error.** A peer that says no is a decision, and dropping it
would leave the sender unable to say why nothing happened. An answer that is neither `job` nor `refused` is a peer
this installation does not understand, and writing it as one of the two states would make a protocol mismatch look
like a decision.

**The tests send to the installation they run in.** Each one pairs the hub's own federation key as a peer and points
that peer at a listener over the same store, so the message is signed, posted to a real socket, verified against the
row pairing wrote, and answered. The only thing it does not exercise is a second machine, and the smoke run covers
that with a real agent and a real machine identifier.

What is still missing is the third thing a federation needs: results. A peer can be asked to run something and this
side learns whether it was accepted, and not what it printed. That is the next row, and it needs a body that carries
back rather than one that only asks.

#### 7.49.148 A two-second wait and a line written by somebody else

The smoke script has four steps that count a line in the hub's log to decide whether a rule sent a notification. Each
of them runs a job, waits, and compares a count. The wait is two seconds, and the line is written by the hub's reader
rather than by the command that started the job, so the four steps are races that are usually won.

One of them lost. The first run of the tree that added the federation sender stopped at the quiet-hours step: the
count of `job.finished: failed` rose across the wait, and the step's message says a notification was sent during
quiet hours. The same tree passed on the next two runs.

The row exists rather than a re-run because a re-run proves nothing: it turns a red gate green without changing the
thing that was red. What is written down here is what is known and what is not.

**Known.** The count rose between two greps taken two seconds apart. The new step's delegated job finished early in
the run, with exit 0, and a success cannot produce the line the step counts. The step cannot say which job's
notification arrived, because it counts a string.

**Not known.** Whether the reader was slow, whether a notification for an earlier job landed late, or whether
something in the run woke a rule that had been removed. A kept log would answer it and there is not one for the run
that failed.

The guard is worth changing, and not in this row: a step that asserts *nothing* happened has to wait for something it
cannot observe, so the honest version of it waits for the count to be stable for longer than the reader's worst
observed delay, and records that delay. That is a change to the notification steps as a group, and it needs its own
evidence rather than a guess about how long two seconds should have been.

#### 7.49.149 The answer a delegated job owes

The delegation ended at "accepted". The asking installation knew its work was queued and nothing else, so a delegated
job was a job nobody could read — and a peer that ran it had no way to say what happened even if it wanted to.

**Two tables, one on each side, because neither installation should write the other's record.** `delegated_jobs` is
the runner's memory: which local job, which asking hub, which of the other side's identifiers. `peer_job_results` is
the asking side's memory: the answer to one request, matched by the runner's job identifier because that is the only
identifier the runner knows.

**A missing row is a real state, and it is stored.** `delegated_jobs.peer_hub_id` is nullable. Pairing is an
exchange, and a hub can be asked for work by an installation it can verify and has no row to reply through — the
signature proves who asked, and the endpoint to answer is a different question. The work runs, the row says no reply
is possible, and the log says why. Refusing the work would be worse: the request was authentic, and the missing half
is the reply.

**The answer carries the peer's own vocabulary.** Its status word, its exit code, its signal, its reason. Translating
them into this installation's words would lose the difference between "the command exited 3" and "this hub thinks it
did", and the second is the kind of thing an operator needs to be able to see.

**Two caps, and the sender says which it hit.** The receiver refuses a tail above 16 KiB rather than cutting it,
because a silent cut is a thing a reader trusts and should not. The sender cuts at 8 KiB, on a character boundary,
because half a character is not a JSON string, and sets `truncated` so the reader knows what it is looking at. A
message that is too long is refused with a sentence rather than truncated at the door.

**A second answer is refused, and an answer to nothing is refused.** A job ends once, so a second result for one
request is a duplicate or a confusion and both are worth a refusal; the primary key on `peer_job_id` is what enforces
it. An answer whose job identifier matches no request here is a peer reporting on work this installation never asked
for, which is either a mistake or a message from an installation that is not who it says.

**The send happens in a task of its own.** A job ends inside the agent's session. Answering the asking hub there
would let a peer that is slow, or switched off, hold the session open, and a transport failure would have to become
either a job in the wrong state or an error that aborts the session. So the announcement is spawned, its failure is a
log line, and the audit row `job.result_sent` records what was delivered.

What is not built here: a retry. If the asking hub is offline when the answer is sent, the answer was gone, and the
asking side's request stayed unanswered with nothing that said why. §7.49.150 is that piece.

#### 7.49.150 The answer that went nowhere

A delegation ends, an answer is sent from a task, and the peer is not there. §7.49.149 recorded the attempt in the log
and nothing else: the asking installation waited for a result that would never arrive, and the installation that ran
the work had no way to say which answers it still owed.

**A timestamp, not a boolean.** `delegated_jobs.answered_at` is written only after the peer answers. A null therefore
means "not delivered", which covers a peer switched off, a row pointing at the wrong endpoint, and a hub that had no
master key when the job ended. Those are different causes and the same consequence, and the consequence is what a
retry needs. A boolean would have said the same and would not answer the next question, which is when.

**Pending is a job that has ended, not a job that is old.** The list is `answered_at IS NULL` and the job in a
terminal state. A job still running has nothing to report and is not a failure to send; a job that ended and was never
answered is. Filtering on a duration would have made the two look the same after a while.

**A delegation with no peer row is not pending.** Pairing is an exchange, and a hub with no row here cannot be
addressed by a retry either. It is excluded rather than retried forever, and the row still says who asked.

**The retry rebuilds the answer from the job.** `answer_body` is shared by the first send and the retry, so the two
cannot disagree about a status or cut an output tail twice. It also means the retried answer describes what happened
rather than what the hub remembers: the status, exit code, signal, and reason come from the job's own row, which is
where the agent's report landed.

**A retry is a command, not a task.** Somebody runs it and reads its output. It sends what it can, counts what failed,
prints a line for each, and leaves the failed rows pending: one peer being offline must not stop the others, and a
peer that answers `refused` has not been told anything, so its row stays pending too.

`peer outbound` now says `answered` or `awaiting`, which is the state before the retry and the state after it.

What was not built when this row landed is a deadline: nothing said how long an unanswered request might stay
unanswered, and nothing reported one. §7.49.151 is that piece.

#### 7.49.151 The request nobody answered

§7.49.150 added a retry for an answer that could not be delivered. It left the other half open: a request the peer
accepted and never answered was invisible, and nothing said how long it might wait.

**One sweep, two callers, like the review escalation.** The serving hub runs it every minute and `aerie-hub peer
overdue` runs it once, through the same function. Two implementations of "what is late" would drift, and the one that
drifted would be the one nobody ran.

**The report is written once, and the database decides which sweep writes it.** The update is conditional on
`overdue_notified_at` being null, so two processes cannot both report one request. The alternative — reading the list,
deciding, then writing — is a race that produces two notifications, and a notification that repeats is worse than a
notification that is late.

**Fifteen minutes, as a constant and as a parameter.** A constant because it is a policy about this installation and
not a property of the schema: longer than a command takes, shorter than a working afternoon. A parameter of the store
query because a test must not wait fifteen minutes to find out whether the deadline works, and a test that waits is a
test nobody runs.

**A refused request is never late, and an answered one never becomes late.** A request the peer refused is not waiting
for anything, so reporting it would be noise about a decision somebody already made. A request with a result is
finished, however long it sat before the answer arrived: the deadline is about a wait that has not ended, and the
query joins the results table to say so rather than trusting a flag that a retry might have set.

**The report is a notification row in the audit chain.** The same shape the review escalation uses, so the rules that
already turn an audit action into a message read it without a new transport, and an operator reading the chain sees
the deadline beside the retry that may fix it. It names the peer, both identifiers, and when the wait started. The
summary says the peer has not answered in so many minutes, which is the sentence a person can act on.

What is not built: a deadline per request. Every request waits the same fifteen minutes, and a deployment with one
slow peer and one quick one cannot say so. That is a column and a command, and it needs a decision about who sets it —
which is the same question as who is told, and that answer is a team, not a hub.

#### 7.49.152 The name a team may show, and the level that says so

A paired hub could ask another installation to run a command and could not learn which projects the team it was paired
for shares. Underneath that gap was a smaller one: `share_project` set the project's team and left its `visibility` at
`private`, and there was no command to change it. Sharing and being visible were the same act in the schema's defaults
and two different decisions in the plan.

**The level is a decision with its own command.** `aerie-hub project visibility <name> team\|private`. It refuses
`team` for a project in no team, which is the rule conversations already enforce: a share with no group to share with
is a mistake in the request, not a level to store. A project stays private when it is shared, so the team can attach a
review process to it without its name becoming readable by everyone in the team — and by the peers of that team.

**The team comes from the peer's row, not from the request.** A pairing names the team it was made for, so a peer has
exactly one answer to "which projects may I see", and a message that tried to name another team has no field to name it
in. That is the whole scoping rule, and putting it in the schema of the message is stronger than checking it in the
handler because there is nothing to check.

**The answer is names.** No identifiers, no repository, no budget, no job list. §7.45.10 makes a project name the
artifact a team may see, and everything else stays behind a binding or a delegation. A name is also what a person
reads: an operator comparing two installations can see that the same project is shared on both without either side
gaining a handle on the other's rows.

**The query filters on the level, so a caller cannot.** `peer_visible_projects` takes a team and returns names where
the project belongs to that team and its visibility is `team`. A handler that read the projects and filtered afterwards
would be one refactor away from answering with a private one; the filter is where the rows are read.

Three tests: the store's, which proves a shared-but-private project stays hidden, that making it private again takes it
out, and that one team's answer never holds another team's project; the API's, driving the real listener and asserting
that no identifier appears in the answer; and the smoke run, which shows the name missing before the level is set and
present after.

What is not built: anything a peer may read beyond a name. Review status, evidence, job history, and machine lists are
all still this installation's own, and each one needs its own decision about what a pairing implies — the same decision
this row made for names, taken once per artifact rather than once for federation.

#### 7.49.153 The review a peer may count and the reviewer it may not name

A peer could see which projects a team shows it and nothing about the work in them. The next question a federated
team asks is "is anybody reviewing this", and the answer to that question is counts.

**One entry per project that has a process.** A project with no review process has no entry, because "there is no
process here" is a fact the project list already carries: the peer knows the name, and an entry with four zeroes would
say the same thing twice and invite a reader to think a review was configured.

**Counts and role names, and no member identifier.** "How is the review going" and "who is reviewing" are different
questions. A pairing implies the first: two teams coordinating on a shared project need to know whether their quorum is
met, whether anything is waiting, and whether somebody asked for changes. It does not imply the second — a member
identifier is a handle on a row in this installation's own team scope, and there is no request a peer makes that needs
it. So the answer holds `assignments`, `pending`, `approved`, `changes_requested`, and the roles the process requires,
because a role is a rule and not a person.

**The visibility filter is where the rows are read.** `peer_visible_reviews` takes the team from the caller — which
took it from the peer's row — and selects projects where the team matches and the visibility is `team`. The test that
matters asserts the negative: a project whose review exists and whose level is `private` produces an empty answer.
That is the case a handler that read first and filtered second would get wrong.

**One query per project, deliberately.** The aggregate is a loop over the team's visible projects with a count per
process. A single joined query would be faster and would also be the query somebody later optimises by dropping the
visibility predicate; keeping the two steps separate means the filter is on the statement that selects the projects,
where it is the only thing the statement does.

Three tests: the store's for the counts and the private case, the API's through the real listener (empty before the
level is set, one entry after, no identifier in the body), and the smoke run, which defines a process on the shared
project and reads the counts back through the CLI.

What is not built: anything that would let a peer *act*. A peer can read the counts and cannot assign, decide, or
escalate; every one of those is a decision made by the installation that owns the reviewer. That is the same line as
the delegation rule in §7.49.145, and it will not move without a decision about which installation's approval counts.

#### 7.49.154 The test that assumed where the clock was

`desktop::tests::the_recent_list_is_newest_first` opened two sessions, closed the first, and asserted that `recent`
answered in descending identifier order. The comment above the assertion says why: both rows were written in the same
second, they tie on `started_at`, and the contract is "started_at then id, both descending". The reasoning is sound and
the premise is not — a session opened at 12:00:00 and the next at 12:00:01 do not tie, the newer one comes first, and
an expectation built from identifiers alone then asserts the reverse of the correct answer.

That is a test that passes about 99 times in 100, and the hundredth is a gate run that fails on a module the change
never touched. It failed exactly that way, and the honest description is that the test asserted an assumption about the
clock rather than the rule the query implements.

The fix is to build the expectation from the rows' own `started_at`: collect the two sessions, sort them by
`(started_at, id)` descending — which is what `ORDER BY started_at DESC, id DESC` means — and compare identifiers in
that order. The tie-break is still exercised whenever the rows do land in one second, and the boundary case no longer
depends on which side of a second the machine was on.

This is the same class as §7.49.143, where two holdout runs in one second were ordered by a random identifier, and the
lesson is the same one in a different place: a test may assert only an order the data can provide. The difference is
that this one could be fixed rather than recorded, because the rule is stated by the query and the test was reading it
wrong.

What it does not fix: any other test that leans on a clock. Only this one is known, and a sweep for the pattern would
be its own row.

#### 7.49.155 The pattern a random identifier contained

`enrolment::tests::the_debug_form_hides_the_secret` built a receipt whose secret was `"ab".repeat(32)` and asserted
that the hand-written `Debug` output did not contain `abab`. The debug form prints the machine identifier, and the
machine identifier is a random UUID in hex: a four-character window of one contains `abab` about once in two thousand
runs. One of those runs was a gate.

**The assertion was about the wrong string.** The secret is 64 characters of `ab`, and `abab` is a pattern that appears
in it — and in a great many other strings. The test now asserts that the *whole secret* is absent, and its first
sixteen characters as well, so a `Debug` that printed a prefix would fail too. Both halves matter, because the two
failure modes are opposite: the old form could fail on a safe value, and it could also pass on an unsafe one that
printed a secret without that particular four characters.

**This is the third test in three rows to assert something the data does not provide.** §7.49.143 ordered two holdout
runs by a random identifier, §7.49.154 assumed where the clock was, and this one searched a random string for a
pattern that belongs to the value it was protecting. The common shape is a test whose assertion is about a *sample*
rather than about the *rule*, and the common fix is to assert the property the code promises: a stable order, a
contract the query implements, and a value that must not appear.

What is not built: a sweep for the pattern. Three have been found by gates, which is a poor discovery mechanism, and a
search for assertions that name literal fragments of values the test itself generates would find the rest of them.

#### 7.49.156 The plan that said built work was unbuilt, and the tables that dropped it

Two documents disagreed with the tree, and six tables in each rendered wrongly. Both mattered in the same way: a
document that misstates what is built is worse than a document that says nothing, because it is read as the record.

**Four claims were false.** The phase plan said Phase 4 had no notifier, no quiet hours, no digest, and no channel
transport; the notifier, the rules, quiet hours, the held digest, and the local and webhook transports all exist and the
smoke run drives each of them. It carried a second Phase 5 row saying the API approval flow was not built, directly
below the row that says it is, which was true of the build before `api_approvals` (migration 0052) and false after. It
said Phase 13 lacked escalation, the holdout runner, and federation, all of which have their own rows in this register.
And the team-accounts row said roles, team scope, visibility levels, and federation were unbuilt, three of which landed
with teams and the fourth with §7.49.142 onwards.

**One heading was nested.** `### Phase 4 status` sat inside `## Phase 1 status`, so every Phase 4 row read as Phase 1
work and Phase 4 had no section of its own. A reader counting Phase 1's rows would have counted eighteen that were not
its own, and the phase's `partial` status pointed at a table three headings away.

**One status line was stale by a phase.** Phase 5 said `partial` while all twenty-one of its rows said `done` and the
intro said the plan's own five extra packages did not exist.

**Six rows per file ended a cell early.** A `|` inside a cell must be written `\|`. Six rows in `phases.md` and six in
this register did not, so the renderer treated the rest of the row as new columns and the text after the pipe vanished
from the table: one of them was a work-package row whose remaining text held the only description of what the
`partial` meant. Row 88 of this register had the opposite problem — two cells folded into one, giving the row three
where the header declares four.

The corrections name what the tree does rather than what was intended. Every table row in both files now has the
number of cells its header declares, checked by counting unescaped pipes row by row against the header of the table it
belongs to.

What this does not fix: nothing checks the shape of a markdown table, so the next row written with an unescaped pipe
will render wrong in the same silent way. A check belongs in `scripts/check-findings.py`, which already reads the
register, and it is not in this row.

#### 7.49.157 The row that named a phase and could not fail

The Phase 0 gate had one item left: "the threat model review, pending, needs the owner". Reading the threat model to
do it found that five of its fourteen invariants named a phase instead of a test.

**A row that names a phase cannot fail.** `Plan: Phase 1` is true of every build before and after the work lands, so
the row says nothing about whether the control exists. Four of the five named phases had been built for months: the
agent's local policy enforcement, job network isolation, capture audit and quarantine, and the process-tree cleanup.
Each had tests. The table did not name them, so a reader comparing the document with the tree could not tell which of
the fourteen invariants were proved and which were intentions.

**What the review did.** Each invariant was read with the test it names, the test was run, and the result recorded.
Every row now names a test or a command, and the five phase rows became four named tests and two partial rows. The
partial rows say what they wait on and where it is tracked: invariant 9 on the approved persistence change, which is
issue #4, and invariant 12 on a signature-gated configuration change, which is Phase 2 and Phase 10 work. The review is
recorded in the document under `## Review`, with what was reviewed, how, what it found, what it is not, and who
accepted it.

**What "accepted" means and does not.** The gate item said "needs the owner", and the acceptance is the owner's: the
review was prepared by the maintainer and accepted on the date the phase plan records. It is not an independent
review, and the document already says that the people who wrote the code are the weakest reviewers of it. The
independent review is its own issue, and this row does not claim to be one.

**What it does not fix.** Nothing checks that a row naming a test names one that exists. A renamed test leaves a row
pointing at nothing, which is the same failure as naming a phase, one rename later. A check belongs beside
`check-findings.py`, which already reads the register, and it is not in this row.

#### 7.49.158 The channel that was a URL on a rule

A rule was two decisions in one row: what to tell somebody, and how to reach them. The address
was a `target` column, the secret was a sealed column beside it, and every rule carried its own
copy. A Slack incoming webhook makes that arrangement worse than untidy, because the URL *is* the
credential: changing it meant changing every rule, and each copy was a copy of a secret.

**A channel is a row.** `notification_channels` (migration `0077`) holds a name, a kind, a target,
an optional SMTP account and recipient, and a sealed secret. `notify channel add|list|enable|disable|remove`
manages them, and `notify rule add --channel` makes a rule name one. A rule that names none keeps
exactly the behaviour it had, so nothing that exists today changed meaning.

**The kinds are a closed set, and the two that are missing say why.** `local`, `webhook`, `slack`,
`teams`, `email`. `desktop` is refused with "arrives with the desktop app, which is deferred to a
later version" and `push` with "needs a device, which is Phase 11", because "unknown kind" would
send an operator looking for a typo in a word that is spelled correctly.

**A target is checked against its kind.** https anywhere, or http to loopback, for the three HTTP
kinds — the rule every outbound path in this workspace follows. `smtp://host:port` or
`smtps://host:port` for email, with plaintext allowed only to loopback. `local` takes no target at
all. The check lives in the store's `add`, so a row cannot be created by another caller that
skipped it.

**A listing masks the path.** A Slack or Teams webhook URL carries its credential in the path, so
`notify channel list` prints `https://host/…` and a delivery reads the whole value from the store.
That is the same rule the audit chain follows about a token: the value that is the secret is not
the value a reader is shown.

**One delivery function, two callers.** The audit reader sends for a rule and `notify send
--channel` sends one by hand, and both go through `deliver_channel`, so the two cannot disagree
about what a Slack body is, which audit row a delivery writes, or whether a disabled channel
delivers (it does not, and it says so).

Three store tests cover the rows and the target rules; two hub tests deliver through a real
listener and prove the Slack body holds exactly one field and that a disabled channel writes
nothing; and the smoke run adds a channel, refuses a desktop one by name, proves the listing hides
the path, and reads a one-field body from a receiver playing Slack.

What is not built: the desktop and push channels, which are issues of their own phases. The row
stays `partial` for exactly those two and says so.

#### 7.49.159 The token that started with a hyphen

`team accept --token` took the token as an ordinary argument. A token is base64url, so one in sixty-four begins with
`-`, and clap reads a value that starts with `-` as an option. The invitation was refused with "unexpected argument
'-b' found", which is a sentence about the parser and not about the token, and it names a flag nobody typed.

It was the smoke run that found it, because the smoke run is the only place a token is minted fresh on every run: every
unit test builds its own token in code and passes it as a string the store checks, so no test ever went through the
parser with a value that begins with a hyphen.

The argument now allows hyphen values. The store still decides whether the value is a token, so nothing is weakened: a
value that is not a token is refused by the code that reads tokens, with a sentence about the token.

What this does not fix: the same shape in any other argument that carries a generated value. A token is the only one
today, and a review of the argument list for values that can begin with `-` is worth doing when the next such value
arrives.

#### 7.49.160 The capture that asked nobody and said nothing

A capture is the one action that reads the screen, the microphone, the camera, the clipboard, or the keyboard without
the person typing anything. The threat model decided that nothing is kept by default; it said nothing about taking one,
and the code said nothing either: `aerie-agent capture` read the screen for whoever ran it, and nobody could see it
happen.

**Consent is a record on the machine that captures, per kind.** `capture-consent.json` in the agent's data directory
holds one entry per kind with the account, the grant time, and an expiry. A consent for the screen does not unlock the
microphone, because the person who agreed to one did not agree to the other, and a single "capture allowed" flag is
exactly the standing permission this record exists to avoid. The longest grant is thirty days: a longer one is a policy
decision somebody should make deliberately, and a year-long record written by a script is the failure mode.

**It lives on the machine.** A hub-side consent would have to arrive over the session before every frame, so an
offline machine, or one whose hub is down, would either capture anyway or fail when somebody needed it. The command
runs where the person is, and the account in the record is the one the agent runs as, read from the operating system:
a consent that named nobody would be a record of a decision no person made.

**The check comes before the display.** A refused capture returns before a backend is chosen and before the sealing key
is read, so a machine with no consent does not touch X11, the portal, or the store. The refusal names the command that
grants it, because a refusal an operator cannot act on is a message they will search for.

**The indicator is a line, printed first.** `capture in progress: <kind> for <account>, consent until <time>` goes to
standard error before anything is read. It is not pretty and it is not a banner, and it is enough to see from a
terminal that something is looking at the screen.

**What the checks prove.** The capture check now runs a capture without a consent and fails if it succeeds, then
records one and proves the frame, the sealing, the quarantine, and the purge still work. The video check does the same
for a recording. Three script-level details came out of this: `xvfb-run` merges the streams, so both checks take the
hash by its shape rather than by its line number, and both assert the indicator line.

What is not built: the interface banner. It needs a live-state channel from the agent to the hub, which is the
desktop-app work, and the row in the phase plan stays `partial` for exactly that.

#### 7.49.161 The guard that only looked when a job arrived

The persistence guard had one trigger: the check after a job. The security page said so plainly — "after each job and
on demand" — and the phase plan kept the row `partial` for it. A machine that ran a job an hour ago and will run the
next one tomorrow left a change in `authorized_keys` in place overnight, and the guard's own audit row would have
dated the revert to a job that had nothing to do with it. A guard whose latency is "the next job" is a guard on
machines that are busy and nothing at all on machines that are idle.

The agent now spawns a watch task in `connect_forever`, before the first session, so it outlives a reconnect: every
`persist.interval_secs` — five by default, and `0` is the documented way back to the check-after-a-job alone — it runs
the same `persist::check` the job runner runs and writes the same `persist.reverted` audit row, with `"watcher": true`
added to the detail so a reader can tell which of the three triggers found the change. The task opens the store once
and holds it, rather than opening it per tick, because a five-second poll that opened a database every five seconds
would be a cost the guard cannot justify.

The pass itself is `watch_once`, a separate function that returns how many files it put back. That split is the test:
two tests call it once against a temporary store and a temporary baseline instead of waiting for an interval, and they
prove the file is put back, the row is written with the marker, the second pass is quiet, and a machine with no
baseline watches nothing. The decision to start the task at all is `watch_interval`, a function that returns `None` for
no paths or a zero interval, and a third test covers that: the spawn is two lines and the question an operator asks is
whether it started.

One trap came out of the change. `persist` in `AgentConfig` carries `#[serde(default)]`, so a config with no `persist`
block takes `PersistConfig::default()` and not the field's own serde default, which would have left every machine that
never mentioned the block at interval zero — a watch that is off on every machine by default and a test that proved
only the field, not the struct. The `Default` implementation is hand-written now, so both routes give five seconds, and
the config test covers the absent block rather than the absent field. `aerie-agent persist status` prints the interval
first, so the answer to "is the watch on" does not need the source.

What this does not do: it does not make the guard a prevention. The interval is still a window, now measured in seconds
rather than in jobs, and an attacker who writes, uses, and restores inside five seconds is not seen. There is no
inotify dependency in the workspace and adding one would not change that, because the copy is restored after the fact
either way. The approved-change path of ADR 0018 is still not built, so every change the watcher finds is reverted.

#### 7.49.162 The guard that knew only how to say no

§7.49.161 gave the guard a timer. It still had one answer, and the answer was no: every change
was reverted, so the product could not add a key through its own interface, and a control that
cannot be used is a control the owner turns off. The phase plan said so in the same sentence as
the baseline — "the approved-change path is decided in ADR 0018 and not built" — and ADR 0018
decided it by hash: a single-use grant that names one path and the SHA-256 of the content that
was live when a person approved it.

**The exchange, and why it starts at the agent.** The hub cannot read a file on a machine it
does not control, so the agent reports: `Payload::PersistStatus` carries the path, the baseline
hash, and the live hash of every protected file that differs. It goes out when the session
opens and once a minute after, and the hub answers with `Payload::PersistGrants`, the unspent
grants it holds for that machine. Protocol 2.1 adds the pair. Both frames are additive and the
agent speaks first, so a 2.0 hub and a 2.0 agent are each other's problem only in the direction
the compatibility rule already refuses: an older side refuses a newer minor.

**The hub keeps two rows.** A signed grant carries an opaque action hash, so the hub cannot
answer "which of these approvals is a persistence one" from `approvals` alone, and it cannot
show a pending change it never saw. Migration 0078 adds `persist_pending`, the last report from
each machine, and `persist_grants`, which names the approval, the path, the hash, and the
expiry. `aerie-hub persist list` reads the first and `persist grants` the second.

**`persist approve` refuses rather than guesses.** Without `--hash` it uses the hash in the
last report and refuses a report older than five minutes, because a file that changed after the
report would make the approval cover content nobody saw; the message says to wait for the next
report or to pass the hash from `aerie-agent persist status`. It refuses a path that the machine
has not reported, and refuses a reported file that is gone, because there is no content to
protect. `--hash` is checked as 64 hex characters before an approval exists.

**The agent verifies twice.** A grant is checked when it arrives — the machine, the expiry, the
key identifier against the pinned key, and the signature — so an unverifiable grant never reaches
disk, where it would read like an approval to whoever opened the file. It is checked again when
it is spent, by the same `pty::verify_grant` a terminal approval goes through, and a third time
against the machine's own ledger of spent approvals: a hub that resent the same list would
otherwise be able to re-approve.

**A refusal is not a failure.** The hub sends every unspent grant, so most of them do not match
the change in front of the agent — they are for other paths, or for content that has changed
again. Each one is left in place until it expires instead of being dropped, because a file that
somebody restores matches the grant it was approved for, and dropping it would turn a restore
into a second approval.

**What the tests prove.** Six tests on the settlement cover the whole decision: a grant bound to
the live hash lets the change stand and moves the baseline, the grant is spent and gone
afterwards; a grant for other content, a grant from another key, a grant for another machine, and
a grant already spent each revert the change; and no grant leaves the guard exactly as it was.
Two tests on the receipt path prove that only a grant this machine pinned is stored and that the
file lands with mode 0600. A hub integration test drives the exchange over a real socket: it
reports a change, sees an empty grant list, approves the reported hash, reports again, and gets
one grant whose action hash is the path and the live content.

**What this does not do.** The report carries hashes and not bytes, so the approver sees no
diff, and ADR 0018's own sentence — an approval is a decision about content and not about a
path — is only half kept: the grant is bound to content, and the person approving cannot read it.
Sending content to the hub is a decision about exposure with its own threat model, so the phase
row stays `partial` and this paragraph is the honest reason. Budget accounting is the other gap:
`aerie-hub approve` counts approvals per hour and warns past the budget, and `persist approve`
does not, because the budget protects a flow that asks repeatedly and this one is started by a
hand.

#### 7.49.163 Two of the five backends that refused everything

The secret record offers eleven backends and the resolver could serve four. The rest stored a
record, reported a health status, and refused every reference with `not built` — a sentence
that is honest and that an owner reading the interface will not meet before they have already
created the provider, pasted a token, and allowed a path.

**Bitwarden Secrets Manager.** A Bitwarden secret is one value with an identifier, so the
reference is `secret://<provider>/<secret-id>` and names no field. The identifier is checked as
a lowercase UUID before any request exists: the value becomes a URL path, so a permissive check
would make `../../v1/...` a request to somewhere else. The access token goes in
`Authorization: Bearer` and nowhere else — not the URL, not a log line, not an error — which is
the same rule the Vault backend follows with `X-Vault-Token`. 401 and 403 are a configuration
error, because the token is the thing to fix; 404 is `not found`, because the account does not
hold that secret; a body without a `value` is also `not found`, since a secret with no value is
one nobody can use.

**1Password Connect.** A Connect server holds vaults, a vault holds items, and an item holds
fields, so the reference is `secret://<provider>/<vault>/<item>#<field>`. The field is matched
against the field identifier first and its label second: an item created in the desktop app and
one created through the API do not agree on which of the two carries the name a person knows,
and a lookup that tried only one would fail for half the vaults. A field whose `value` is null is
`not found` rather than an empty string, because an empty secret that resolves silently is worse
than a refusal.

**What a check can prove.** Neither service has an unauthenticated health endpoint, and a health
request that guessed a path would read a secret to prove a token — the wrong way round. So
`check_one` reports such a provider `ok` when the record has a host and a credential, which is
everything a check can know without reading a secret. The first resolve proves the token, and
its refusal is recorded as `secret.refused` like any other.

**The tests.** Each backend has a fake server over loopback that records the request it
received, which is how the claims about the header and the request line are checked and not
asserted from memory: the token appears in `Authorization` and not in the request line, a 401 is
a configuration error, a 404 is not-found, a body without a value is not-found, and a reference
that is not a UUID is refused before a connection is attempted — proved by pointing it at a port
where nothing listens. The resolver has one test that a Bitwarden reference reaches the backend
at all, so the dispatch cannot silently fall back to the `not built` arm.

**What this does not do.** KeePass and the three cloud managers still refuse by name, and their
arm is now the one the `not built` test exercises, so the message stays covered. The
`request_secret` tool and the protocol path from an agent are still missing, and so is the setup
form: a person can create a Bitwarden or 1Password provider from the command line and not from
the interface.

#### 7.49.164 The secret that had no path to the child

The resolver worked: five backends, an allowlist, a minute budget, audit rows that never hold a
value. The injector worked: `aerie-hub inject --secret-stdin` puts a value on an inherited
descriptor and the value is absent from `/proc/self/environ` and `/proc/self/cmdline`. Between
them there was nothing. A job on a machine could not ask for a secret, so every backend was a
feature an owner could configure and no job could use, and the phase row said so in one
sentence.

**The declaration, not the value.** `aerie-hub run --secret '<reference>:stdin'` stores what the
job needs on the job row (migration `0080`). The declaration is parsed at the hub, so a scope
this build cannot honour, or a string that is not a `secret://` reference, is refused before a
machine is woken — a job that fails at the machine for a typo costs a wake-up and a round trip.

**The job waits.** When the frame arrives, the agent does not start the process. It sends
`secret.request` and parks the frame in a map, one entry per declared secret, and the hub
records a `pending` lease. `aerie-hub secret lease list` shows the queue, `secret lease allow
<id> --value-stdin` seals a typed value with the master key, `--reference <ref>` resolves one
through the same resolver everything else uses, and `secret lease refuse <id>` records a no.
This is the human in the loop: nothing runs with a value until a person has answered.

**One delivery.** The dispatcher tick — the same place a job cancel is sent from — pushes
`secret.answer` with the value. The delivery is written to the row before the frame goes out, so
a reconnect does not deliver the value twice, and a session that dies after the write leaves a
lease marked delivered and unused, which is the safe direction: the owner sees it and grants
another. The agent reports `secret.used`, and only then does the hub drop its sealed copy and
mark the lease used. A lease that was never delivered cannot be spent, and one machine cannot
spend another machine's lease — both are tested.

**Where the value lands.** Two scopes in this change: `stdin` writes the value to the child's
standard input and closes it, and `file` writes a `0600` file under `<data-dir>/secret-files`,
gives the child the path in the variable the declaration names, and deletes it when the job ends
through a `Drop` that runs on every exit path. A test spawns a child that prints the file's mode
and its content and then asserts the directory is empty, which is what makes the deletion a
claim and not an intention.

Plan 7.21's first preference, a descriptor, was left out with a reason that turned out to be
wrong — `pre_exec` is not needed and `unsafe_code = "forbid"` does not block it. §7.49.165 adds
it, and the paragraph that used to stand here is recorded there rather than deleted.

**Two minutes, then no.** An owner who is asleep has not said yes. The hold fails after two
minutes with that sentence and the job exits without a process, so a prompt nobody sees does not
stop a machine's queue.

**What the tests prove.** Seven store tests cover the lifecycle: a request is pending and holds
no value, a granted lease is delivered once and then spent, the sealed value is gone after use, a
denied lease can never be granted, a machine cannot spend a lease it was not given, an expired
grant is not delivered and is marked expired, and a lifetime outside the range is refused. Four
hub tests cover the request path, including that an audit chain holding `secret.granted` and
`secret.used` never contains the value. Three agent tests cover the injection: a value arrives on
stdin and nowhere else, a file secret is `0600`, correct, and gone afterwards, and a second stdin
secret is refused rather than silently dropped.

**Ten seconds was too short.** The first version of the stdin test gave the job ten seconds, and
the gate killed the child instead of failing the claim: the writer is a task on the same runtime
as the rest of the gate's work, and a loaded machine made the limit real. The test now allows a
minute and reports the exit code and signal in the assertion, so a failure says what happened.

**What this is not.** It is not the model's `request_secret` tool: the caller is a job's
declaration and not a planner's decision. (The third scope arrived in §7.49.165.) It is not the interface prompt: `secret lease` is the
prompt, and the panel that shows it is the remaining piece of the setup form. And it is not
output redaction: a child that prints its own stdin puts the value in the job's output, and the
redactor that would catch it does not know the value yet.

#### 7.49.165 The descriptor that was never impossible

The story above said it plainly: plan 7.21 prefers a memfd on fd 3, `pre_exec` is the only route
to a chosen descriptor, and the workspace sets `unsafe_code = "forbid"`, so the pipe is the
closest thing the build can offer. Every clause of that is true and the conclusion was wrong, in
the way that only a conclusion can be wrong: `crates/hub/src/inject.rs` had been handing a secret
to a child on an inherited descriptor since §7.49.120, without `unsafe`, in the same workspace.
The claim was not a limit of the platform. It was a limit of what I had read before writing it
down.

**The mechanism, which is older than the claim.** A pipe created without `CLOEXEC` survives
`exec`. Nothing needs to be placed on a chosen descriptor: the descriptor keeps the number the
kernel gave it, and the child is *told* the number — `AERIE_SECRET_FD=7` — instead of being made
to assume 3. No `pre_exec`, no `unsafe`, no audit of a fork handler's async-signal safety. The
hub's injector proved this for its own child; the agent now does it for a job's.

**What was added.** `SecretDescriptors` holds the read ends of the pipes for one job, so they
outlive the spawn and are dropped once the child exists. The scope is `fd`, the declaration names
the variable, and the value is capped at 16 KiB with a message that names the file scope, because
writing more than a pipe holds before the child exists would block the agent on its own write.

**What the tests prove, and why they are shaped that way.** The test child reads
`<$AERIE_SECRET_FD`, then counts the value in its own `/proc/self/environ`, in
`/proc/self/cmdline`, and on its standard input — four claims in one child, so an implementation
that quietly also wrote the value to stdin or to the environment fails rather than passes. A
second test declares two `fd` secrets and asserts each arrives on its own descriptor, because
"one descriptor" and "any number of descriptors" are different features. A third covers the guard
itself: it keeps its read end until the spawn, and it refuses a value larger than a pipe.

**The lesson, stated where it can be found.** The wrong sentence was written in a story, in a
test comment, in `docs/components/secrets.md`, and in the phase row, and it was repeated in the
summary that closed the session. A limitation claimed in four places is not four times as true;
it is one unchecked reading with four copies. The check that would have caught it is a search:
before writing "this workspace cannot", search the workspace for the thing.

**What this does not do.** It does not make the value invisible to the child — the child is
supposed to read it — and it does not add the output redaction that §7.21 asks for and this
build still lacks. The interface prompt and the model's tool are still missing.

#### 7.49.166 The declaration that could never be parsed

`declared_secrets` separated a `--secret` entry into its reference and its scope with
`split_once(':')`. A reference begins `secret://`. So `secret://vault/db#password` split into the
reference `secret` and the scope `//vault/db#password`, `parse_reference` refused `secret`, and
every real declaration failed — while `-:file:DB_PASSWORD_FILE` worked, because a dash has no
scheme to be confused with. The scope test in the same function then reported the *scope* problem
first for some entries, which is why the messages looked plausible.

The parser is a scanning function now. It walks the colons after the scheme, ignores a colon
whose head is not a reference (that colon is part of the path), and takes the first colon whose
head is `-` or a parseable reference. The word after it must be a scope this build has. A
misspelling is refused by name — `secret://vault/db#token:mqueue` says "mqueue is not a secret
scope" — rather than silently becoming standard input with `:mqueue` folded into the path, which
is the failure that a "only known words count" rule would have produced. A path that contains a
colon and is followed by the word `fd`, `stdin`, or `file` would be misread; no provider in this
build has such a path, and the function says so.

The lesson is the same one §7.49.165 wrote down and this row repeats because it landed the same
way: the commit shipped with no test of the parser. The receiver had a test for the delivery, the
agent had tests for the injection, and the one function between an operator's flag and the job
row had none — so the gate was green with a feature that could not be used. Two tests now:
the parser over the three scopes, the default, a dash, and four refusals; and a round trip of
`Request::Run` carrying a declaration, because a field dropped in serialisation would look like a
job that asked for nothing.

#### 7.49.167 The redaction that was required and missing

Plan 7.21 lists the rule in the same breath as the injection: "stdout and stderr are scanned and
redacted for the value and its encodings before streaming". The injection was built, tested, and
described — and the scan was not built. The gap is not theoretical: the output goes into the
job's rows in the store, over the session to the hub, into the interface, and into a model's
context, and a child that echoes what it was given is the ordinary way a program reports a
failure with its input.

**Where the scan sits.** In `read_stream`, before `jobs::append_output` and before the
`JobOutput` event, so there is no path from the child's bytes to the store or the wire that skips
it. Each stream gets its own redactor: a value split across two reads is a fact about one stream,
and a shared one would hold back the tail of stdout while stderr went on.

**The forms, and the honest limit.** The raw bytes, hexadecimal in either case, base64 with and
without padding, base64url, and percent-encoding in either case. Those are the forms a program
emits as a side effect of handling a value. A form someone chooses deliberately — a custom
alphabet, a Caesar shift, a fragment of the value — is not covered, and the module's own
documentation says so. A redactor that claimed otherwise would be a promise that fails against
anybody who tries.

**The chunk boundary, which is the hard part.** Chunks are 32 KiB reads; a value can straddle
two of them, and a scan that looked at one chunk at a time would miss precisely the long values
worth stealing. The redactor holds back the last `longest pattern - 1` bytes and emits them when
the next chunk shows what follows. Two thresholds keep the hold-back from becoming a problem:
the raw form is a pattern from two bytes, so a short value is still removed; the encoded forms
are patterns from eight, because the six-byte hex form of a three-byte value appears in ordinary
text; and no pattern longer than 4 KiB is used, because the tail waits for the longest pattern
and a 4 KB secret's base64 form would hold back 5 KB of output at every boundary. A value that
large belongs in the file scope, where nothing waits.

**What the tests had to change.** The four injection tests asserted that the value appeared in
the output — which is now the bug. They prove delivery by hashing what the child read and
comparing digests, so the test can tell "the child received the value" from "the value was
printed", which are the two claims the old shape conflated. The digest is of the value plus the
newline for the stdin scope, because that scope appends one; the first run of the test failed on
exactly that difference, and a digest makes it visible where a string comparison of the whole
output would have hidden it.

**What this does not do.** It does not cover a deliberately encoded value, and it does not redact
the value out of the *hub's* copy of anything else — a model's context, an artefact, or a
conversation — because the hub never receives the value in the first place. The interface prompt
and the model's `request_secret` tool are still to come.

#### 7.49.168 The request that nobody could see

The lease path works: a job declares a secret, the hub records a pending lease, the dispatcher
sends the value once the owner answers. The owner's view of all that was `aerie-hub secret lease
list` on the hub's own machine, so a request from a machine in another room was a line in a
terminal somebody had to remember to look at. The plan's own words are "the hub pauses the job and
shows a secure prompt in the authenticated UI".

**What the page is.** `GET /admin/secrets` returns the providers — kind, host or path, allowlist,
rate limit, last health — and the pending requests — purpose, machine, job, scope, variable,
waiting time. `SecretsView.vue` shows both: a banner that counts the waiting jobs and says the job
does not start until one is answered, a card per request with the exact `secret lease allow` and
`secret lease refuse` commands, and a provider table with a health chip.

**What the page is not, and why that is the harder decision.** It does not accept a value, and it
has no button that answers a request. The admin surface is read only — every route there is a
`GET`, and the hub refuses a `POST` to `/admin/` with a sentence that names the command line — and
that rule was written for a reason a secret makes sharper rather than weaker: a browser tab is the
easiest thing in this system to leave open, and the two writes that matter here are "hand over the
value" and "decide where a value may come from". A field bound to a secret would also put the
value into the tab's memory, its history, and whatever the browser does with form fields.

So the page shows the command. The operator runs it where the value is, pipes it on standard
input, and `secret.granted` names the account. One test asserts the page has no `input` and no
`button` at all, which is a strange test to write and the only one that keeps a well-meaning
change from adding one.

**The part that is not built.** The setup form. Adding a provider is a state change with the same
argument against it, and the phase row keeps saying so. Making that form safe needs its own
decision — a write route with a confirmation that is not a session cookie, or a desktop-app
prompt — and this row does not pretend to have made it.

**What a reader of the page learns.** Which providers this hub can resolve and whether they last
answered; what a job is asking for and why; how long it has waited; and how to answer it. Which is
everything except the value, and the value is the only thing that must not be there.

#### 7.49.169 The tool that had nowhere to run

§7.21 says the agent determines that it needs a secret and calls `request_secret`. This
architecture has no agent that executes tools: the hub is an OpenAI-compatible endpoint, it
answers a proposal, and the client decides what to do with it. So the tool cannot be a function
inside the hub — there is nothing to call. It has to be a route the client calls with the
arguments the model produced, and the answer has to be the shape the plan allows a model to see:
"secret granted, lease <id>, injected as <scope>".

**Two routes.** `POST /v1/secrets/request` takes the machine, the job, an optional reference, an
optional scope and variable, and the purpose. It checks that the machine is an identifier the
store knows and that the job names something, so a typo becomes a refusal rather than a prompt
somebody has to read and deny. Then it creates the lease through the same `accept` the agent's
frame uses, and answers `201` with the lease and its state. `GET /v1/secrets/leases/<id>` reports
the state — `pending`, `granted`, `denied`, `expired`, `used` — and never the value; the value
does not exist in either response, and cannot, because the owner has not typed it yet.

**One lease, not two.** The interesting failure was not the route but the collision: a caller asks
before the job runs, and the agent asks again when the job reaches the machine. Two leases means
two prompts, and worse, the value delivered for the first lease would never be spent by the job
that holds the second. `secret_leases::reusable` finds the lease a job already has for one
secret — machine, job, reference, scope, and variable, newest first, still pending or granted and
not expired — and `accept` returns it instead of creating another. A lease that was denied,
expired, or used is not reusable: an owner's refusal is not undone by the next request.

**The default scope is a descriptor.** A caller that does not know what the program expects is
more likely to be right with `fd` than with a standard input the program may already read. The
default is set in one function so the route and its documentation cannot drift.

**What the tests prove.** Two API tests: a request becomes a pending lease whose answer carries no
value, the state route reports the same lease before any answer, and the agent's later request
finds that lease; and a request for a machine the store does not know answers 404 and leaves no
lease behind, which is the difference between a refusal and a prompt. One store test covers the
reuse rule and the three states that must not be reused.

**What this does not do.** It does not wait. The plan's flow pauses the job and shows a prompt;
here the caller polls the state route, and the pause is the agent's, which holds the job until the
answer arrives. It also does not extend the request past the owner's command line: the route
creates the question, and answering it is still `aerie-hub secret lease allow`. An interface that
could answer would be the write the read-only admin surface does not have (§7.49.168).

#### 7.49.170 Four backends that were names

`Kind` is a closed set of eleven backends, and `crates/hub/src/secrets.rs` matched four of them
into one catch-all that answered `not built`. The record was accepted, the health check was
recorded, the allowlist was stored, and every reference through the provider failed with a
configuration error. That is a worse state than an unknown kind: the product said the backend
existed and then said it did not.

The catch-alls are gone. Every arm names a variant, so a twelfth kind is a compile error until it
has a backend, which is the only way a closed set stays closed.

**Azure Key Vault.** The credential is one JSON object — tenant, client identifier, client
secret — and the host is the vault. A client-credentials token for `https://vault.azure.net/.default`,
then `GET https://<host>/secrets/<name>[/<version>]?api-version=7.4`. A secret whose value is a
JSON object needs a field, and both `#name` and `#/name` are accepted, because the two ways people
write a JSON pointer disagree and neither is wrong. The one parse that mattered: a failed token
request answers with `error_description` and `error`, and the first is the sentence that says what
is wrong — a client that reads `error` reports "invalid_client" for a tenant that does not exist.

**AWS Secrets Manager.** One signed POST with `X-Amz-Target: secretsmanager.GetSecretValue`. SigV4
is four chained HMACs and a canonical request, so it is written here over `aerie_policy::hmac`
rather than pulled in as a client library for one call. The head of the request is built by hand
as an ordered list of the headers that are signed, so the `SignedHeaders` value and the headers
actually sent cannot disagree — the defect that costs an afternoon is a header in one list and not
the other. A pinned chain signature is compared against a value computed with Python's `hmac`, so
the test compares this code against another implementation rather than against itself.

**Google Cloud Secret Manager.** A service-account key signs an RS256 assertion, the assertion is
exchanged at `POST /token`, and the value is read at
`GET /v1/projects/<p>/secrets/<n>/versions/<v>:access`. The signature uses `ring`, which every
binary already links through rustls: a JWT library would have been a new dependency, a new
advisory surface, and more code than the forty lines that sign one assertion. Two things cost
time. `ring`'s `UnparsedPublicKey` for RSA wants the PKCS#1 `RSAPublicKey` DER, and an SPKI blob —
what `openssl rsa -pubout` writes, and what most documentation shows — is rejected with
`Unspecified`, which says nothing. And the base64 decoder emitted bytes without masking its
accumulator, so a 256-byte signature decoded to garbage; the same bug appeared in the KeePass
parser on the same day.

**KeePass, read only.** KDBX 4 is a container: fixed header, a block sequence, a SHA-256 and (in
4.1) an HMAC over it, then a sequence of `[HMAC][length][data]` payload blocks that decrypt to a
gzip stream, an inner header, and an XML document whose protected values are one continuous
ChaCha20 stream read in document order. Every one of those was traced against `pykeepass` and a
second implementation, and every one had a way to look right while being wrong:

- **Two keys, and they are not the same.** The KDF produces the transformed key, which keys the
  payload block HMACs and the header HMAC. The AES key is `SHA256(master_seed ‖ transformed)`.
  Using the transformed key as the cipher key decrypts to nothing and still verifies every block,
  so a test that only checks "no error" passes and the entries are absent.
- **The KDF is named inside its own parameters**, by `$UUID`, and KDBX 4.0 writes no KDF block at
  all. A parser that looked for a block found AES-KDF with no rounds in every database, and Argon2
  in none. Argon2's `M` is in bytes, not KiB.
- **The header's integrity values are not blocks.** The 32-byte hash and the 32-byte HMAC sit
  after the terminator, untyped. Read as blocks they consume the first payload block and the file
  desynchronises one block later, which reads as a corruption rather than as a parser bug.
- **The payload is the gzip stream itself.** The compression flag covers the inner header and the
  XML together; there is no separate footer, and a parser that expects one loses 32 bytes of XML.
- **The tree is XML.** The KDBX 3 element stream is gone in 4.0, and the root group is the
  database: KeePass's own tools show its entries at the top level, so its name starts no path
  component. The first version of this parser produced `Root/apps/db-password` and could not find
  the entry it had just read.
- **The protected stream's key is derived, not stored.** ChaCha20 with key `SHA512(k)[..32]` and
  nonce `SHA512(k)[32..44]`, where `k` is the inner header's key.

The derivation is deliberately slow — a second or more of Argon2 — so it runs on a blocking
thread. A resolver that ran it on the reactor would stall every other request for the duration,
which is the kind of defect that only shows under load.

**What a health check can prove.** Vault has an unauthenticated endpoint. The four cloud services
do not, and a request that proved a credential would be billed and audited at the provider, so
their check proves the record — a host and a credential that parses — and the first resolve proves
the credential. KeePass can do better for free: reading the signature and the version refuses a
wrong path, a KDBX 3 file, and a file that is not a database without spending the derivation. It
does not spend it, because in a 4.0 file a wrong password and a careful forgery produce the same
payload HMAC failure, and the one message says both.

**What the tests prove.** 37 tests across the four modules, 12 in the resolver. Azure, AWS, and
Google Cloud each run against a fake server on loopback that reads the request this code builds —
the token request, the signature, the target header — and answers with the provider's shape. AWS
compares a canonical signature against another implementation's. Google Cloud compares a signature
made with `ring` against a public key derived from the same fixture. KeePass opens a database
written by `pykeepass` and reads two entries, five fields, and a custom string; refuses a wrong
password with a crypto error that never holds a value; refuses an edited header before the
derivation; refuses a KDBX 3 file by name; refuses a foreign outer cipher and a file that is not a
database; and proves through the store that a `secret://` reference resolves to the fixture's
value.

**What is not built.** Writing to a KeePass database: the format is read, not written, and a writer
would keep a second copy of the KDF's work in memory for every change. A KDBX 4.1 header-HMAC
fixture: the parser checks it, but `pykeepass` writes 4.0 only, so the 4.1 path is checked against
the format and not against a file, and the plan says so rather than implying a test it does not
have.

#### 7.49.171 The branch no file could reach

KDBX 4.1 signs the header with an HMAC that 4.0 does not, and the two are checked differently: 4.0
proves the header with its SHA-256 alone, and 4.1 adds a value keyed by the master seed and the
derived key, so an editor who can recompute a hash cannot recompute that. `crates/hub/src/keepass.rs`
has the branch. Nothing proved it, because every fixture in the tree came from `pykeepass`, which
writes 4.0 only. A branch that no file reaches is a branch that has been read and not tested, and
calling it built would have been the kind of claim this plan exists to make expensive.

**The fixture is a file this workspace did not compute.** The 4.0 fixture already carries 64 bytes
after its header — an SHA-256 and an HMAC — because `pykeepass` writes both even when it names the
version 4.0. The HMAC there is over the 4.0 header, so the file cannot be replayed as 4.1 by
flipping one byte: the hash covers the version field and fails first, which is exactly what the
first attempt did. The fixture is built by deriving the key in Python — `argon2.low_level.hash_secret_raw`
with the Argon2d parameters the header names, 64 MiB and 14 passes — then computing
`HMAC-SHA256(SHA-512(0xff×8 ‖ SHA-512(master_seed ‖ transformed ‖ 0x01)), header)` over the header
that says 4.1, and writing both values. `pykeepass` opens the result, so the file is valid to an
implementation that did not write those bytes. The committed fixture is therefore a value this
workspace did not produce, which is the only property that makes the test worth having.

**Two tests.** The 4.1 database returns exactly the entries the 4.0 one does — the payload is
shared, so a parser that ignored the HMAC would pass this one, and that is deliberate: it detects a
regression in the read path, not the verification. The second test is the one that matters: it
edits a byte of the master seed and **recomputes the SHA-256**, which is what an editor who knows
the format would do, and the file is refused — with an error that names the HMAC, so the test
cannot pass on the hash check by accident.

**What the version actually buys.** For a 4.0 file this build cannot tell a wrong password from a
careful forgery: the derivation is what fails, and the payload HMAC reports it as one sentence that
names both. For a 4.1 file the header HMAC is checked before any payload block, so an edited header
is refused on its own account. That is the difference the two files exist to show.

#### 7.49.172 The check that nothing checked

§7.49.156 added a rule to `scripts/check-findings.py`: a table row whose cell count differs from
its header's is a row the renderer truncates, and the file has to fail. The rule found seven
damaged register rows and repaired the habit that wrote them. Nothing tested the rule.

That is the same class of defect the plan keeps finding, one level up. The script prints "every
table row has its header's cell count" on every gate run, and a script that prints a reassuring
sentence is read as a check whether or not it can fail. `cells()` subtracts the escaped pipes from
the total, `table_problems()` finds each table's header before counting, and both are simple — and
simple code that has never been run against a bad input is code that has been read.

**`--self-test`.** It writes two temporary Markdown files. The first has a pipe escaped as `\|` in
a cell and must report nothing; the second has a bare pipe, which ends the cell, and must report
exactly one problem, naming line 3 and both counts. The gate runs the self-test before the real
check, so the rule is proved on every run and not only when a row happens to be damaged.

**The first version of the self-test was wrong**, which is the useful part. It wrote the bad row
with `\|` — the escaped form — because the string was built through two layers of quoting, so the
case meant to fail was the case meant to pass, and the self-test reported that an unescaped pipe
"was not reported" while inspecting a file that held none. The fix was one character in the
fixture and not in the checker, and the only reason it was found is that the self-test was run
before it was wired in. A test that is written and not run is the same object as the check that
was written and not tested.

**What this does not do.** It does not test the defect-reference half of the script, which reads
`git log`; a test of that would need a temporary repository and a known history, and the shape of
the failure there is loud rather than silent — a missing row number fails every run of the commit
that names it, on the commit's own first push. If that half ever stops being loud, it gets the same
treatment.

#### 7.49.173 The banner that would have disconnected the agent

Every capture prints a line before it reads: `capture in progress: <kind> for <account>, consent
until <second>`. That line is the right witness for the person sitting at the machine, and it is no
witness at all for the owner of ten machines. The Phase 4 row named the gap and the shape of the
answer — "the banner in the interface, which needs a live-state channel from the agent" — and the
first design for that channel would have been a defect.

**The obvious channel is a second connection, and it is wrong.** `aerie-agent capture` is a
command, not a frame on the agent's session: it reads a display, writes a file, and exits. The
straightforward way to announce it is for that process to open its own session with the machine's
credential and send one frame. The hub keeps one session per machine, and a new one replaces the
old — there is a test named for exactly that — so announcing a screenshot would disconnect the
agent serving that machine, in the middle of a job, because somebody looked at the screen.

**So the channel is a file both processes already can reach.** The capture writes one record under
`capture-state/` in the data directory, mode `0600`, holding the kind, the account the consent
names, when it started, and when the consent runs out. The agent that holds the session reads the
directory every two seconds and sends `capture.state` for each capture that is new and each that is
gone — once each, and not once per tick, so the frames are a statement of what is running rather
than a heartbeat. The hub holds the entries in memory, keyed by machine, and the hub's `forget` is
called where the session closes, because a capture is a fact about a live process on a live
session: a table would outlive both and leave a banner saying that a machine is reading somebody's
screen when nothing is.

**Liveness is the mechanism, not a courtesy.** A capture that is killed never writes an "ended"
line. The record therefore names the process that wrote it, and the reader drops an entry whose
process is gone — so a signal, a panic, or a `kill -9` clears the banner on the next poll instead of
leaving it until the consent expires. On a system with no `/proc` that check is not available and
the entry ends with its consent, which is the bound the consent already carries; the module says so
rather than pretending the check is portable.

**Three limits, stated.** A capture shorter than the two-second poll is not announced. A screen
capture is usually shorter than that, and a single screenshot has no duration to show, so the
banner is really for audio, video, an owned clipboard selection, and input injection — the captures
that last long enough for an owner to want to know. An entry is dropped when its consent expires,
whether or not the process reported an end. And the frame carries five facts: kind, account, start,
consent end, and the machine it arrived on. No frame, no path, no window title, no size, and nothing
that was read.

**The banner is the one read that polls.** Every other read on this surface is a gesture — a page
asks when it is opened, and `DesktopPanel` asks the operator before it asks the hub. A banner that
appeared when a page was opened would be a report about the past, which is the opposite of what it
is for. What it reads is five facts about a kind of capture, on a route with no side effect, so
polling here is not the exposure that polling a screenshot would be. The component also refuses to
shout: a refused read empties the banner instead of printing an error, because a banner that
complained about an expired key on every page would train people to ignore the one that matters.

**What the tests prove.** Five registry tests — a repeated frame changes nothing, an ended frame
removes and never adds, an entry past its consent is not returned, a closed session forgets, and
the per-machine bound holds. Five record tests — the record round-trips as the frame, a dead
process's record is dropped and its file removed, an expired record is dropped, a directory that was
never written is empty and not an error. An agent test that the first poll sends one frame, the next
sends none, and the end sends one. A hub session test that a `capture.state` on a live session
becomes an entry and that closing the session removes it. A route test that the body names the
machine and its hostname and holds no path and no hash. And six banner tests, one of which asserts
that the banner has no input and no button, because a control there would be a write on a surface
that has none.

**What is not built.** The consent *confirmation* — a capture that asks the person at the machine
before it reads — which is a prompt on the machine and not a banner anywhere, and which the owner
decision of 2026-11-02 put beside the banner rather than inside it.

#### 7.49.174 The question the record was not asking

The consent is a standing permission: a file in the agent's data directory that names the account,
the grant time, and an expiry of at most thirty days. The line a capture prints says it is
happening, and the banner says so in the interface. What none of them is, is a question. On the
twenty-fourth day of a record a capture found a live permission and read, and the three things that
say so were a line in a terminal nobody was watching, a banner on a page nobody had open, and a
file nobody had looked at since the first day.

**The plan asked for this and the row said it was missing.** The owner decision of 2026-11-02 put a
confirmation beside the indicator. This is the confirmation.

**A question on the terminal, not on standard input.** `/dev/tty` is opened and not
`io::stdin()`: a capture is frequently run with its output piped or captured, and a question read
from standard input would be answered by whatever the pipe carried. The terminal that ran the
command is where the person is, and that is who the question is for.

**`yes` and nothing else.** `y`, a blank line, an end of file, `yes please`, and `YES!` are all a
refusal, because a confirmation a stray keystroke passes is not a confirmation, and an empty answer
is what a closed terminal and a pressed Return both produce. The timeout is thirty seconds and it
ends in a refusal: the question must not become a command that hangs until somebody notices it.

**The record is checked first.** A confirmation cannot replace the consent. The order is: is there
a live record for this kind, and then, does the person at the machine say yes to this act. Both
must hold and neither implies the other.

**No terminal is not a bypass.** A cron job, a service, and a script have nobody to ask, so the
capture proceeds only when `--yes` was passed and otherwise refuses with a sentence that says so
and names the flag. `--yes` is a person saying yes in advance, written where a reader of the script
can see it, in `ps`, and in the history — which is why it is a flag and not an environment variable,
which would be inherited by every child and invisible a week later.

**The audit distinguishes the two.** `capture.confirmed` carries the kind, the account, the
consent's expiry, and the source: `terminal` or `flag`. A machine that captured ten times with
nobody present should read as ten rows with `flag`, and it does.

**What it is not.** It is not a control against somebody who can run as this account: they can pass
`--yes`, and they could rewrite the consent file. It is a control against a capture that nobody
meant to take — a script left in a crontab, a permission granted for a demonstration three weeks
ago, a command aimed at the wrong window — and against the case that matters most, a person
sitting at the machine who would have said no if anybody had asked.

**What the tests prove.** Four in `consent.rs`: only `yes` in its case variants with its line
ending is a yes; a `no` and an end of file are refusals that name what was wanted; a typed `yes`
returns `Confirmation::Terminal`; and the flag returns `Confirmation::Flag` and reports itself as
`flag`. The timers and the terminal are not in the tested path by construction — `read_confirmation`
takes a reader — and what is left untested is `/dev/tty` opening and the thirty-second timeout,
which are one call and one `recv_timeout` each. `scripts/capture-check.sh` proves the end-to-end
refusal: a consented capture, run under `setsid` so there is no controlling terminal even on a
developer's machine, refuses with "needs a confirmation", and the same command with `--yes`
produces a sealed frame.

**The alternative that was rejected on the way.** Reading the answer from standard input would have
been one line shorter and wrong for every capture whose output is piped, which is most of them in a
script.

#### 7.49.175 The query that was a boolean on one server

The gate runs a smoke script against a real Postgres server with a real hub. It stopped at a step
named "a peer sees the review counts and not the identifiers":

```
storage error: error occurred while decoding column "answered":
mismatched types; Rust type i64 is not compatible with SQL type BOOLEAN
```

The query in `aerie_store::federation::outbound` selected `r.peer_job_id IS NOT NULL AS answered`
and read the column as `i64`. In SQLite that expression is a `0` or a `1`, and reading it as an
integer works. In Postgres it is a `BOOLEAN`, and the row fails to decode — so the federation review
list worked on one server and not the other, and nothing before the smoke run executed it.

**Why nothing caught it.** The Postgres step of the gate compares the two migration sets and their
catalogues, and runs every store test whose name ends in `_on_postgres`. There were two, for leases
and project spend. The schema check cannot see a query at all, so a query that is correct in one
dialect and wrong in the other was covered by nothing except the smoke script — which is why the
smoke script is in the gate, and why this was found on the day it was written rather than by a
user.

**The fix is standard SQL and not a conditional.** `CAST(CASE WHEN r.peer_job_id IS NOT NULL THEN
1 ELSE 0 END AS BIGINT)` is understood by both dialects and yields an integer in both, so the Rust
side stays `i64` and neither branch of a `#[cfg]` is needed. `::bigint` would have been shorter and
is Postgres only; `CAST(… AS BIGINT)` is one line longer and works in the file this workspace runs
on both.

**The test that would have caught it** is `the_outbound_list_decodes_on_postgres`, and writing it
found two more defects of the same shape one level down. `bootstrap_owner` creates the one default
workspace, so it cannot be called twice in a database — and the `_on_postgres` tests share one
database, so the projects test and this one raced for it. Both now read the owner the other one
wrote instead of failing on a constraint that is doing its job, and the reason is written beside
the code so the next test that needs an actor does not discover it again.

**What this says about the gate.** A schema comparison is not a query check. Every shared query is
one dialect's syntax away from a failure that only appears at runtime, and the only place that runs
a real server end to end is the smoke script. The register has a row for this and the plan keeps
the smoke step where it is; a cheaper answer — a lint that refuses a bare `IS NOT NULL AS` in a
shared query — would be a rule with a false positive every time a boolean is what the caller
wants, and this workspace has no such caller today.

#### 7.49.176 The form that needed a token from elsewhere

Every backend was built and a provider could still be added only from the hub's command line. The
Phase 4 row said why: the admin routes are reads, because a browser tab is the easiest thing in this
system to leave open, and the two writes that matter are handing over a value and deciding where a
value may come from. Adding a provider is the second kind. A tab that could add one could point
every later request at somebody else's host, and the owner would learn about it from a resolution
that went to the wrong place.

**The refusal was right; the shape of it was wrong.** What the operator actually needs is to stay in
the browser and still have a person where the hub runs agree to one decision. That is a token:

```
$ aerie-hub secret setup-token vault --kind vault
9f2c…            # printed once, standard output
one vault provider named "vault" may be created with this token in the next 300 seconds
```

The row holds the SHA-256 of that value and never the value, so a copy of the database is not a set
of working tokens. The token names the provider and the kind, so a token for `vault` cannot add an
`age` provider and a mistyped form cannot overwrite a name under cover of another kind. It is spent
by one conditional `UPDATE` — `… WHERE token_hash = $1 AND provider = $2 AND kind = $3 AND used_at
IS NULL AND expires_at > $4` — rather than a read followed by a write, because two tabs submitting
at the same moment is exactly the case a read-then-write gets wrong. And it lives five minutes:
long enough to paste, short enough that a token left in a shell history is worth nothing by the
time somebody finds it.

**The route.** `POST /admin/providers` is the one write on the HTTP admin surface. It requires the
admin key, which says who is asking, and the setup token, which says that somebody at the hub agreed
to this one thing. The credential in the body is sealed with the hub's master key before the row is
written. A hub with no master key refuses: `load_or_create` would make a new key and orphan every
sealed credential the hub holds, which is the kind of convenience that turns a lost key into a
silent data loss. The answer carries the provider's name, kind, host or path, allowlist, rate limit,
and enabled flag — and never the credential, not even its length.

**The form.** `ProviderForm.vue` is behind an "Add a provider" button rather than on the page,
because the page is a read and should stay one until somebody asks for more. It cannot be sent
without a token, its submit is disabled until the token and the name are there, and it wipes its
copy of the credential and the token when the hub accepts. A local backend is asked for a path and a
network backend for a host, so the form cannot send a shape the store will refuse.

**What the tests prove.** Six store tests: a token is spent once and only for the provider and kind
it names, it stops working at its expiry, the table holds a hash and not the token, a listing holds
what can still be spent, pruning removes what expired, and an empty provider or hash is refused
before a row is written. Three route tests: no token and a token for another provider both add
nothing, a good token adds one provider once with the credential sealed and unreadable by the same
key the resolver uses, and a body that is not a provider or names an unknown kind is a 400. Five UI
tests: the form is not on the page until it is asked for, it cannot be sent without a token, it
sends what was typed and wipes the credential, it shows the hub's refusal and stays usable, and a
local kind asks for a path.

**What is still not built.** An interface that answers a secret request. That write hands over the
ability to allow a value, and no token makes a tab the right place for it: the operator runs
`aerie-hub secret lease allow <id> --value-stdin`, and the audit chain names who allowed it.

#### 7.49.177 The first run that took three commands

A new hub served nothing, and making it useful took three facts and two commands in the right
order: `aerie-hub store init --owner … --password-stdin` for the account, and `AERIE_BASE_URL`,
`AERIE_MODEL`, and a key on standard input for the endpoint. Each of them works, and together they
are a first ten minutes that only somebody who has read the documentation gets through.

**What makes it awkward is when it runs.** The page has to be reachable before the hub has an
account, so it cannot be protected by an API key that does not exist, and anybody who can open the
port can open the page. Two ways out: refuse to serve anything until a command has been run, which
is where this started, or let the page exist and make the *decision* one person's. The second is
what a hub with no owner prints at startup:

```
This hub has no owner. Open http://127.0.0.1:8080/setup and paste this token:

  9f2c…

It works once, for 300 seconds.
```

The token is a row in `setup_tokens` with purpose `first-run`, stored as its SHA-256, spent by one
conditional `UPDATE`, and issued only while no owner exists. So the trust is exactly what the
command line's was — whoever can read the hub's terminal — and it is not widened by the page
existing.

**The order inside the route is the control.** The first version validated the password, then wrote
the owner, then parsed the provider kind — so an unknown kind left a hub with an owner, no provider,
and a closed wizard. Everything that can be checked without writing is now checked first
(`setup::check`), the token is spent second, and the writes happen third, in one function that
re-checks. A first run that fails after the spend is a restart, which issues a new token, and that
is a bad five minutes rather than a hub nobody can finish setting up.

**What it writes, and what reads it.** The owner and workspace through `bootstrap_owner`, and the
installation's provider — `owner_user_id IS NULL` — through `providers::add`, with the key sealed by
the hub's master key. `store_provider_config` reads it at startup when the environment names no
provider, so the wizard's work is what the chat path answers with: an environment setting still
wins, because a person who set one said so on that command. A provider is optional: a hub that
serves the interface, the agents, and the webhooks is a real deployment, and every model request
then says it has none.

**The page.** `ui/src/views/SetupView.vue` reads `GET /setup`, shows the form only while the hub
needs it, cannot be sent without a token, and shows what the hub refused. It is the one route the
navigation bar does not link, because a hub is set up once and a permanent link to a page that says
"already set up" is a link to nothing.

**What the tests prove.** Six in `setup.rs`: the status flips when the owner is written, the provider
is the installation's with a key the resolver's own master key opens, a first run without a provider
leaves a hub that serves no model, the route closes once there is an owner, a short password and an
unknown kind are refused **before anything is written**, and a first-run token is spent once and
cannot be replaced by a provider token. One route test: `GET` says the wizard is open, a `POST`
without the token is `401` and leaves no owner, the same `POST` with it is `200` and writes the
owner, and a second `POST` is `401`. Four page tests: the form appears, the closed notice replaces
it, the button is disabled without a token and the request carries the token and the parsed models,
and a refusal is shown while the form stays.

**The alternative that was rejected.** A first-run page with no token would let anybody who reaches
the port create the owner account, which is the whole hub. The token is cheap, it is what the
provider form already needed, and it keeps the trust at the terminal.

#### 7.49.178 The sweep for tests that assert a sample

Three rows record the same defect found three times: an assertion about an order between two rows
written in the same second, the same assumption a second way, and a four-character fragment searched
for inside a random identifier. Each was a test that asserted something the data does not promise.

**What the sweep found.** Every `sleep` in the test sources — 74 of them — was read. Three were
waiting for an event without a deadline, and one of those is legitimate:

- `broker::tests::a_quarantined_instance_refuses_immediately` slept 250 ms for a 200 ms quarantine.
  A 50 ms margin on a loaded machine is a coin toss, and a test that fails when the machine is busy
  teaches people to rerun rather than to read. It now polls for the release with a five-second
  deadline and fails with the window named.

- `hold::tests::a_wait_ends_at_the_release` slept 700 ms to assert the waiter had **not** finished.
  A negative assertion needs some time to conclude anything, so this one stays a sleep — shortened
  to 500 ms, with a message that states the property ("a release ends it and nothing else does")
  rather than a duration.

- The two others a scan flagged are poll loops with a deadline: a federation send that has to
  become visible as a pending answer, and a child that has to be reaped. Both are the shape the rule
  asks for, and both fail with the value they saw.

**The rule, where the next one will read it.** `CONTRIBUTING.md` now says it: assert the property
the code promises, not a sample of it. A test that needs to know that something has happened waits
for it with a deadline; a test that needs to know that something has *not* happened says how long
it waited and why that duration is the property rather than a guess.

**What this does not do.** It does not turn every sleep into a poll. A poll loop that spins on a
shared database is its own source of flakes, and the four that remain are the ones a person looked
at. Nor does it add a lint: refusing `sleep` in a test would refuse the one case above that needs
it, and the rule is about what the assertion says, which no regex reads.

#### 7.49.179 The deadline nobody could set

§7.49.151 gave every peer one deadline: fifteen minutes, one constant, one sweep. The row said the
next step was a deadline per peer, because a hub in the same rack and a hub across an ocean are not
the same wait. With one clock, either the quick peer is reported while it is working or the slow one
is left silent for a quarter of an hour after it has stopped answering, and the operator learns to
ignore the report.

**The column.** `peer_hubs.deadline_secs` (migration `0084`) carries 900 by default, which is the
value every peer had, so a pairing made before this migration behaves exactly as it did. A deadline
below the sweep's minute is refused: the sweep runs once a minute, so a shorter one reports a
request the next pass would have reported anyway, and a zero reports every request the moment it is
made.

**The comparison is per row.** `federation::overdue` no longer takes a deadline; it joins the peer
and compares `j.created_at <= $1 - p.deadline_secs`. It also returns the deadline it used, so the
notification and the audit row name the peer's own clock rather than a constant — a person reading
"has not answered in 2 minutes" needs to know which clock that was.

**Two commands.** `peer pair --deadline` sets it at the exchange, which is when a person knows what
the peer is, and `peer deadline <peer> --seconds` changes it later. Both are audited: `peer.paired`
now carries the value, and `peer.deadline` is a new row.

**Two defects found on the way.** `peer overdue` listed the requests *after* calling the sweep, and
the sweep marks what it reports as reported — so the command printed "0 reported" over an empty list
and showed nothing. The list now comes first and the sweep after it, and the audit row carries both
counts. And the test that pairs a second peer passed a name where `paired_by` is a foreign key to
`users`, which the database refused, which is what a foreign key is for.

**What the tests prove.** A store test pairs a quick peer at 120 seconds, gives the existing one
3,600, records one request for each, and checks three moments: a minute in, neither is late; two
minutes in, only the quick one is, with `deadline_secs = 120`; an hour in, both are, and the slow
one reports 3,600. A second test refuses a deadline under a minute and an unknown peer, and proves
the default survives. The hub's own federation tests still pass unchanged, which is the point of a
default that keeps today's behaviour.

#### 7.49.180 The timeout the sweep did not read

§7.49.178 swept the test sources for a `sleep` followed by an assertion. It did not sweep for the
same shape spelled as a short `timeout`: a limit chosen to be "long enough for the happy path and
short enough to be fast", with an assertion after it about what the limit did.

`runner::tests::a_timeout_kills_the_process` ran `tail -f` with a 300 ms limit and asserted
`timed_out`. Under the full suite, once, the run ended without the timeout — the streams closed
first — and the assertion failed with no information about how. Three hundred milliseconds is inside
the range where a loaded machine, a sandbox that is starting, and a scheduler decide what happened.

**The fix.** One second, which is still inside a test run and outside that range. And the assertion
now carries the exit code, the signal, the duration, and the chunk count, so an occurrence says what
happened instead of that something did. That is the same rule as the sweep: a failure has to name
what it saw.

**What the sweep missed, and why it is worth saying.** The rule in `CONTRIBUTING.md` is about the
assertion, not about `sleep`. A duration is a guess whether it is written as a sleep before the
assertion or as a limit inside the call. The next sweep reads both.

#### 7.49.181 The reader that read too soon

Four runner tests read a job's output through `collected`, which drained the sink with `try_recv` in
a loop. The chunks are forwarded by the reader task, and that task can still be finishing when the
job's process exits — so on a loaded machine the loop read nothing, and the assertion said "the
descriptor must carry the value: " with an empty string after the colon. The test then reports that
a secret was not delivered when it was.

**The fix is in the helper, not in the four callers.** `collected` now reads until the channel
closes or is quiet for a hundred milliseconds, with a deadline so a sender a worker forgot to drop
cannot hang a test. The quiet window is the property: the reader sends as it reads, and a hundred
milliseconds of silence after the process has exited is a reader with nothing left to send.

**Why this is the same row as the sweep and not a new class.** Both defects are a test reading a
sample of something the code produces over time: one waits a guessed duration, the other takes
whatever is queued at the instant it asks. The rule in `CONTRIBUTING.md` covers both, and the
lesson from the second is that a *helper* is where the pattern hides: four tests failed together
when one function read too soon, and each of them looked like its own flake.

#### 7.49.182 The ledger that answers the cost question

`grant_usage` is a running total per grant and per day. It answers "how much of this grant is
left", which is what a cap needs, and it cannot answer "who spent another person's tokens this
month, and on what", because by the time it is written the caller, the provider, the model, and the
second of the call are gone. That second question is what a cost dispute asks, and the threat model
names it.

**One row per charged call.** `cross_user_calls` (migration `0085`) holds the grant, the caller, the
provider's identifier and its name, the model, the day, the second, the tokens, and the cost. The
identifier is there because the price table names it, and the name is there so a person reading the
ledger does not have to join.

**Written in the same transaction as the total.** `grants::charge` inserts both before it commits,
so a call refused for passing a cap leaves neither a total nor a row, and a call that was charged
always has a row. That is the property the test asserts: two charges and a refused third produce two
rows with 90 tokens and 10 micro-units between them.

**`charge` takes a `Call` and not four loose numbers.** The four numbers were `tokens`, `micros`,
`day`, and the grant; a ledger needs six more facts, and a function with ten positional arguments is
a function whose next caller passes two of them in the wrong order. The single production caller in
`provider.rs` fills the struct from the gate (caller), the permit (provider), and the config (model).

**The reconciliation, and the bug in it.** `grants::reconcile` groups the month by caller, provider,
and model, and `aerie-hub provider ledger --month YYYY-MM` prints one line each, defaulting to this
month. The first version of `next_month` split `YYYY-MM-01` with `split_once('-')` and read `11-01`
as the month number — which failed to parse, fell back to January, and made every reconciliation an
empty range. The test caught it on its first run, and the helper now has its own test, because
"this month" is a default that fails quietly.

**What a difference between the two means.** The ledger and the totals are separate on purpose, so
they can be compared. A month whose ledger sums to less than `grant_usage` is a defect in one of
them, and it is now a question somebody can ask.

#### 7.49.183 The provider that needed no password

`aerie_llm::Config::validate` refused an empty key for every endpoint. That is right for a remote
provider and wrong for a local one: Ollama on `127.0.0.1:11434` authenticates nothing, and the rule
that makes it safe is the transport rather than the credential — the request never leaves the
machine, so there is nothing for a key to protect.

Worse than being unable to use it was how it failed. The first-run wizard accepted an empty key,
stored the provider, and the hub then started with no provider at all, because `store_provider_config`
builds the config and `validate` refuses it there. The person who set the hub up saw a hub that
answered nothing and a log line they were not reading.

**The rule, in one place.** An empty key is allowed exactly where the URL is loopback — `127.0.0.1`,
`localhost`, `[::1]`, which is the same set `is_transport_safe_url` already allows plaintext on —
and refused everywhere else with a sentence that says a remote endpoint needs a key. The client also
omits the `Authorization` header entirely rather than sending `Bearer ` with nothing after it: an
empty bearer is a different request from one that does not ask, and a local server that logs headers
would show it on every call.

**Where it is checked.** `validate` is still the authority, and the wizard now runs it on the form
before it spends its token — so the refusal appears on the page, next to the field, rather than in a
hub that starts an hour later without a provider. The command-line path loses its own private
empty-key check for the same reason: one rule, in the place that owns it.

**What the tests prove.** One client test over the three loopback spellings (a provider with no key
is accepted) and both refusals (a remote endpoint with no key, and a plaintext remote endpoint,
which is the neighbouring rule). One wizard test: a remote provider with no key is refused by
`check` and leaves the hub un-set-up, and a loopback Ollama with no key is written and readable as
the installation provider.

**What is still not built.** A provider that needs a key on a _remote_ plaintext endpoint. That is
not a key problem — it is the transport rule, and the transport rule stays.
