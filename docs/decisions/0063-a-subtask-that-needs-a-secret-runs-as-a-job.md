# 0063: A subtask that needs a secret runs as a job on the agent

Status: accepted. Built in the subtask secret-flow step.

Parent: [docs/README.md](../README.md).

Supersedes: the "one model call, no tools, no process" sentence in
[§7.49.310](../plan/implementation-plan.md#749310-a-subtask-is-text-with-a-kind-and-a-depth),
for the case where the work needs a secret. The model-only subtask remains the default and keeps
its old rules.

## Context

The first subtask build was one hub-side model call with a closed kind, no tool catalogue, and no
process (§7.49.310). That shape cannot carry a secret. The secret request flow delivers a value to
a **job's child process** on an agent: the owner answers a lease, the agent holds the job, the hub
sends the value on the machine's authenticated session, and the agent injects it into the child.
The hub never reads the value, and the model never sees it.

A model-only subtask has no machine and no child, so a lease for it would have nowhere to deliver.
Adding a `subtask_id` column alone would put the identifier on a row while the value still reached
a machine job, which is not "an answer reaches only that subtask". Letting the hub-side subtask
runner read the value would widen the capability in the one direction ADR 0016 forbids: the
plaintext would reach hub logic and the model prompt. A second broker would contradict the same
record.

The owner chose the remaining shape: give the subtask a process.

## Decision

**A subtask that needs a secret is a job-backed subtask.** The hub creates the subtask row first.
It then queues a job on the same machine as the parent turn, inside the bot's container, under the
parent bot's identity, with the subtask's input, depth, and budget carried on the job. The job is
the subtask's process. The model call remains on the hub and runs after the process, over the
redacted output.

**The request is the job's declaration, through the existing flow.** The job declares one secret
with the existing `JobSecret` shape. The agent sends `secret.request` and holds the job. The
request names the subtask identifier the job carries. The hub checks that identifier against the
job row before it creates the lease, so a lease names a subtask only when the job does. The same
`secret_leases` table, the same `accept`, `allow`, `refuse`, `expire`, and `answers` calls, the same
card, and the same injector are used. There is no second broker and no second value path.

**Approval, refusal, and expiry are the existing lease states.** An approval is delivered once on
the machine's authenticated session and injected into the subtask job's child. A refusal or an
expiry settles the job as failed with the owner's sentence, and the subtask row records that the
process failed. The value is never written to the subtask row, the job row, the model prompt, an
audit row, or a log line.

**The hub does not read the value.** The hub creates and decides the lease; the agent opens the
sealed value on its own session and writes it into the child. The agent removes the value from the
job's output before any byte reaches the hub, using the existing redactor, so the model's context
holds the process output without the secret.

**One process, and no model-visible tool catalogue.** The subtask model is still offered no tools.
The process is the only action, and it is the argv the parent turn named. The container is the
boundary (ADR 0045), not the host. The job is gated as any container job is; a host command is
never the shape.

**What it never does.** A subtask cannot approve, change policy, merge, write outside its
container, or delegate further. It cannot reach another machine. It cannot request a secret for a
process the parent turn did not name, and it cannot raise a second card for the same job: the
store's `reusable` rule keeps one lease per job and secret.

**The caps stay.** `subtasks::start` still refuses a third depth, more than eight running subtasks,
a negative budget, and a malformed output schema. The job carries the depth and budget for the
agent's own bound and for the audit; the model call still checks the budget before spending. The
parent turn and the subtask never share a lease, because `reusable` keys on the job identifier and
the parent's job is a different job.

## Consequences

- A person sees the subtask identifier and kind on the same secret card as an ordinary request,
  and the process the value will reach.
- The value reaches exactly one child process on one machine, through the one injector.
- A subtask that needs no secret keeps the old model-only path; it does not become a job.
- The job adds a machine queue entry and a process, bounded by the existing job timeout, the
  subtask concurrency cap, and the bot's container.
- A subtask whose process fails is settled `failed` with the job's redacted sentence. The caller
  reads the row instead of a model answer.
- The tree now names the machine and job a subtask ran in, so the card and the tree can be read
  together.

## Alternatives considered

- **Add a `subtask_id` column and leave the value going to the parent's job.** Rejected: the
  answer would reach the parent, not the subtask, and the subtask could not use it.
- **Let the hub-side runner resolve the value.** Rejected: plaintext would reach hub logic and the
  model prompt, against ADR 0016 and §7.21.
- **Build a second broker for subtasks.** Rejected: the same controls would be duplicated, and a
  second delivery path is a second place to get the rule wrong.
- **Give the subtask model a tool catalogue and let it call `request_secret` during the model
  call.** Deferred: it needs a tool loop and an execution path inside the subtask, which is larger
  than this slice. The job-backed declaration gives the same card and the same injection today.

## References

- [ADR 0016](0016-secret-provider-interface.md): the value goes to the injector, not the model or
  the agent logic.
- [§7.21](../plan/implementation-plan.md#721-human-in-the-loop-secret-requests): leases, the
  prompt, and the injection orders.
- [§7.49.310](../plan/implementation-plan.md#749310-a-subtask-is-text-with-a-kind-and-a-depth):
  the model-only subtask this record narrows for the secret case.
- [§7.49.343](../plan/implementation-plan.md#749343-a-subtask-that-needs-a-secret-runs-as-a-job):
  the build record and its tests.
