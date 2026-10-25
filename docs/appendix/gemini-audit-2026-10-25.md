# Gemini audit, 2026-10-25

Status: accepted as input. This is a record of an external review. The plan's response is in section 7.48.

Parent: [docs/README.md](../README.md).
Disposition: [7.48 Audit response](../plan/implementation-plan.md#748-audit-response-2026-10-25).

The text below is reproduced as received, with light formatting fixes only. Do not edit it to match the plan. If a later audit disagrees with this one, add a new record.

---

Technical Architecture Risk Profile

Aerie is one of the most security-conscious agent designs specified. It properly recognizes that the model is an adversary and treats tool outputs as untrusted vectors. However, looking closely at the intersection of the file subsystem, networking primitives, and multi-machine architecture, there are several subtle vulnerabilities where an agent could execute a bypass, achieve data leakage, or create non-deterministic race conditions.

1. Structural Vulnerabilities & Exploit Vectors


File Subsystem: TOCTOU (Time-of-Check to Time-of-Use) Race Conditions

The plan states that file writes specify an expected_sha256 to prevent lost updates, and unified diffs require matching base hashes.
• The Vulnerability: During non-interactive jobs, sequential tool loops call read_file, perform calculations, and then call apply_patch or write_file. On a live filesystem, if a parallel process or user activity alters the file target after the agent computes the base hash but immediately before the atomic write swap, the rewrite can split files or misapply chunks.
• If a model is tricked via prompt injection into patching an active script inside a shared worktree path, it can exploit the delay between verification and application to append raw code or bypass interpreter rules.
• The Fix: Implement an OS-level file-locking mechanism (flock on Unix, shared-exclusive locks via CreateFile on Windows) within the agent file utility module. The agent must hold an exclusive lock on the file descriptor for the entire duration of a read-modify-write tool transaction.

Desktop Containers: Loopback Network Leakage in Rootless Runtimes

The container design relies on rootless Podman or Docker to spin up lightweight Ubuntu desktop environments, setting egress_mode = none by default.
• The Vulnerability: By default, rootless networking stacks (like slirp4netns or basic user-space network proxies used by Docker/Podman) map the container host's loopback interface to a gateway IP address inside the container (often 10.0.2.2 or 172.17.0.1). An agent executing inside the GUI container can simply bypass the egress restriction by dialing the container gateway on port 8787 or 8788, hitting the Aerie hub or daemon directly, or accessing other local-only services running on the machine loopback.
• The Fix: When initializing the rootless container via Podman/Docker, the agent must pass explicit network isolation parameters (e.g., --net=none or custom firewall configurations that explicitly drop traffic destined for the gateway IP or host subnet ranges).

Local OCR Evasion & Context Exposure via Vision Models

The screenshot protocol utilizes local OCR passes (Tesseract or an on-device model) to detect credential patterns (private keys, API tokens, card numbers) and quarantine the image before passing a redacted copy to upstream vision providers.
• The Vulnerability: Text scraping via traditional on-device OCR is fragile. Font size variations, canvas rendering scales, color gradients, terminal syntax highlighting blocks, or stylized text (such as ASCII art or oblique angles) can lower text detection confidence and cause the classifier to miss credentials. If a sensitive capture bypasses local identification, it transmits plaintext secrets directly to an external OpenAI-compatible model provider context.
• The Fix: Do not rely on raw text matching alone. The agent must implement a process-aware context mask. When taking a desktop capture, use the OS compositor APIs to query active window titles, process ownership, and screen space coordinates. If a password manager window, shell session displaying active environment profiles, or web browser on a banking domain is visible, the entire bounding box coordinates of that application window must be completely pixelated or masked out by default prior to running text-based OCR scanning.

2. Operational & Synchronization Blind Spots


Key Pool Race Conditions & 429 Cascading Failures

The design utilizes a multi-key round-robin pool that tracks health status, token quotas, and rate limits, putting failing keys into a cooldown quarantine.
• The Vulnerability: When fanning out asynchronous automation workloads via run_on_machines, multiple subagents running in parallel can blast the provider endpoint simultaneously. If the local rate-limit bucket syncs asynchronously across separate worker threads with any lag, all keys in the pool could execute concurrent upstream calls that trigger immediate, synchronized 429 Too Many Requests responses from the model provider.
• This drops the entire key pool into quarantine simultaneously, causing an artificial denial-of-service state for the interactive conversation thread.
• The Fix: The Model Provider Crate must implement a centralized, strictly serialized request broker with token-bucket pacing per upstream provider instance. Parallel worker threads should never fire model requests directly; they must push request handles onto a serialized internal queue that matches the provider's exact reported rate limits (RPM/TPM).

Distributed Deadlocks during Multi-Machine File Transfers

Files move between machines through a hub-mediated stream, where the sender builds a transfer manifest, streams chunks, and waits for a signed receipt from the receiver.
• The Vulnerability: If a complex orchestration task causes Machine A to stream a file to Machine B while Machine B simultaneously initiates a file stream back to Machine A across the same hub connection pool, the channel can suffer from channel starvation. If the hub's processing buffer for incoming chunks fills up while both machines are waiting for signed receipts before emptying their local read buffers, the entire multi-machine communication tree will deadlock.
• The Fix: Impose strict asynchronous timeouts on all file transfer phases and isolate the file chunk transport channels completely from the low-latency command/control WebSocket control channels.

3. Data Model Constraints & Missing Edge Cases


Schema Scaling and Hard Limits on Append-Only Output Logs

The data model stores raw execution output blocks inside the job_outputs table using a sequential structure (job_id, seq).
• The Vulnerability: Long-running compilation chains, dependency indexing tasks, or database sweeps generate vast quantities of output text. Storing massive text block records directly inside SQLite rows can degrade performance quickly, bloat write-ahead logs (WAL), and slow down index lookups across the operational audit layers.
• The Fix: Modify the job_outputs approach. Store raw output lines or stream streams inside file-backed circular ring buffers inside the designated workspace subdirectory (.aerie/jobs/). Store only file descriptors, byte range markers, seek offsets, and chunk hashes within the job_outputs database table rows.

Cryptographic Drift & Asymmetric Key Expiry

Downstream agents pin the Hub CA and machine certificates which renew automatically every 30 days over the authenticated control loop.
• The Vulnerability: If a machine remains offline or loses connectivity past the 30-day certificate lifetime window, its local client certificate expires permanently. When the machine attempts to dial back into the hub, the mutual TLS handshake fails decisively at the gateway. Because the control loop is broken, the agent can no longer request or receive an automated certificate renewal. It is permanently orphaned.
• The Fix: Introduce an out-of-band certificate recovery window or implement a secondary asymmetric signature check. If an agent presents a valid enrollment signature generated by its core 32-byte machine secret key over the renewal request payload, the hub should accept the request and issue a new certificate even if the current TLS transport layer certificate has lapsed.

4. Gaps in the Quality Gate & Containment Engine


Separation-of-Duties Deficiencies in Solo Deployments

The design emphasizes that the Quality Gate does not depend on the multi-bot squad feature, but uses different model families (family_distinct) to keep verifiers separate from workers.
• The Vulnerability: In a pure single-owner deployment without third-party model access (e.g., an entirely air-gapped system powered solely by a single local large language model structure via Ollama), the family_distinct constraint can fail closed to a permanent blocked loop. If only one highly capable model family is available on the local deployment hardware, the framework loses its automated code verification capacity.
• The Fix: Create a fallback verification protocol for single-family execution tiers. When model family isolation is structurally impossible due to hardware limits, the Quality Gate must degrade gracefully by applying mutation check multipliers, forced adversarial code generation variants, or strict formatting rule validators that don't depend entirely on cross-model review loops.

The Unknown-Failure Freeze Leak

When a critical constraint is breached, the task moves to the unclassified lane, initiating a system-wide freeze on the target workspace, unassigning the bot tracking token, and marking the environment read-only.
• The Vulnerability: While the Aerie orchestration plane suspends task execution instantly, active processes already running down inside a child terminal session or execution fork can continue writing or interacting with the network if they were previously granted an egress allocation window. The freeze isolates the orchestration loop but leaves active processes moving forward below the agent boundary.
• The Fix: The transition into the unclassified freeze lane must issue a mandatory SIGSTOP or kernel freeze instruction across the entire system process tree group associated with that specific workflow_id.

5. Architectural Comparison: V1 Boundaries vs. V2 Realities

To prevent future implementation failures when moving from a single-owner environment to federated cross-user workspaces, look closely at the shift in the data isolation layout:

Security Domain	V1 Single-Owner Architectural Assumptions	V2 Federated Team Security Realities	Potential Structural Breaks
Data Separation	Monolithic configuration state. The master key unlocks all credential profiles.	Cryptographic row isolation via strict tenant keys.	Data leakage if raw SQL statements slip past the repository validation layer.
Credential Lease	Centralized hub keys map securely to a single global entity workspace.	Local-only secret injection. Cross-user tokens are never pooled or visible.	Malicious execution commands could craft strings that extract peer handles.
Verification Authority	Pure fact matching against a local CI chain or localized test output logs.	Signed cryptographic multi-party quorums over cross-user outputs.	Single-point verification failure if peer hubs pass unverified claims.


Structural Hardening Checklist

To ensure absolute system stability before beginning the Phase 1 implementation slice, resolve the following structural definitions:
Let me know your thoughts on these points:
• Should we specify exclusive transaction file locking inside the protocol and agent crates to prevent base hash modification races?
• Do you want to explicitly declare container networking parameters with --net=none to eliminate gateway routing paths in rootless configurations?
• Shall we detail the database table updates for the ring-buffered log output storage format to prevent WAL bloat?
