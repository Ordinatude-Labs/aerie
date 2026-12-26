# 0044: The assistant acts through gated tools, and a privilege is granted once, for a session, or always

Status: accepted.

Parent: [docs/README.md](../README.md).

## Context

The window's chat cannot act. A message goes to a provider and a string comes back: no file is read,
no command runs, nothing is created. Everything that *does* act is somewhere else — the planner
proposes a command and `aerie-hub plan --execute` runs it, the API hands an external client an
`aerie_run` tool call that the client must execute, and the MCP client can list and call tools but
nothing connects it to a model.

That is not a local coding assistant. A person who asks "why does this test fail" expects the assistant
to read the file, run the test, look at the diff, and change something. The product owner's sentence:
*"We need tool calls, os access, we also need the bot to be able to access the network, etc. All things
a local coding assistant could do."*

The same request carries the safety rule: *"If it doesn't have privileges, it should prompt the user
with a card to allow it once, allow it in this session, or always allow it."*

## Decision

**A tool call is a gated action, executed on a machine, and the hub runs the loop.**

The model is given an OpenAI-shaped tool catalogue. When it asks for a tool, the hub — not the window
and not the client — decides whether the call may proceed, executes it, appends the result as a tool
message, and asks again, up to 40 turns and 8 parallel calls per turn. The window shows the
conversation, the calls, and the decision.

**Tools execute through the agent, on a machine.** The desktop enrols *this* machine on first run, so
"run this" has a target exactly as "run this on the build box" does. That reuses every control that
already exists rather than duplicating them: the sandbox and scratch directory, allowed roots, the
capability set, the network policy per job, approvals, and the audit chain. A tool executor inside the
hub would be a second execution path with its own sandbox, egress rule and audit log — a second thing
to get right for no capability the agent does not already have.

**A privilege is a grant with a scope.** A call that the policy does not allow outright produces a
**privilege request** instead of running. The request names the bot, the tool, and the exact action —
for a command, its argument vector; for a write, its path; for a fetch, its host. The window shows a
card with four answers:

| Answer | Meaning |
|---|---|
| **Allow once** | this exact action, this time; the grant is single-use and is spent when the call runs |
| **Allow for this session** | this exact action until the hub process exits; held in memory, never written down |
| **Always allow** | this exact action until it is revoked; a row in the store, visible in Settings |
| **Refuse** | the call does not run and the model is told so, in one sentence |

A grant is **bound to the exact action**, not to the tool. "Allow `cargo test`" is not "allow
`cargo test` with a different argument vector", and "allow writing `src/main.rs`" is not "allow writing
anything". That is the same rule the approval chain already uses for a persistence change (ADR 0018)
and for a job (ADR 0004), and it is what makes "always allow" a decision a person can still recognise
a week later.

**Network access is per bot and per call.** A bot carries a network policy — `off`, `allowlist(hosts)`,
or `on` — which becomes the job's `NetworkPolicy`. It defaults to `off`: a bot that has not been told it
may reach the network cannot, and a call that needs it raises a privilege request like any other action.

**The tools are the ones a local assistant needs.** Read a file, list a directory, search files, write
or create a file, create a workspace, run a command, fetch a URL, ask for a secret, and call an MCP
tool. File work stays inside the machine's allowed roots; a write outside them is a refusal, not a
prompt, because no grant makes a path legal.

**Every call is audited, and no audit row holds content.** A call records the tool, a hash of its
arguments, its risk class, its decision, and the length of what came back — never the file's contents,
never the command's output, never a secret.

**Prompt injection is assumed.** A file the assistant reads may contain instructions. That is precisely
why a write, a command, or a fetch is a privilege request rather than an inference: the model asking
for it is not the authority, and a grant is the person's. The window shows the exact action being asked
for, in the form it will run.

## Full permissions is a mode that answers the card for you

A person may want an assistant that does not stop to ask — the owner's sentence: *"a full permissions
mode where the agent doesn't ask for permission to run tools and whatnot and can just run."*

It exists, and it is a **mode**, not a grant:

- It is set **per bot**, from a control in the composer that is **always visible** while a person is
  typing, and the answer is **saved as the bot's preference** — the owner asked for exactly that:
  *"should be allowed to be saved as the preference, but it should be available as a changeable option
  in the chat by the user and always shown."* This paragraph replaces an earlier rule that the mode was
  per session and never written down; a mode nobody can see is worse than one they can change.
- Changing it is one click, and the chat line says which way it went. It is audited like any other
  preference change.
- It **answers the privilege request as allowed**. It does not create an `always` grant, so turning the
  mode off leaves no standing permission behind.
- It does **not** lift a **refusal**. The gate's three answers are allow, ask, and refuse; full
  permissions turns *ask* into *allow* and leaves *refuse* alone. A destructive or critical action is
  still refused, because that is a rule about what this product will do unattended rather than a
  question for the person in front of it (ADR 0004).
- It does **not** open the network. The bot's network policy is a separate switch and stays where it is:
  reaching the internet is a decision about data leaving the machine, not about interrupting somebody.
- It does **not** widen the sandbox. Allowed roots, the scratch directory, and the capability set are
  containment, not permission, and a mode that changed them would be a different product.
- Every call it allows is **drawn and audited as auto-allowed**, with the mode named, so a transcript
  reads as what happened rather than as a person having answered.

The window shows the mode in two places — the control in the composer, which reads **Allow all** when it
is on and **Ask** when it is not, and the marker on each call it allowed — because a mode that removes
the question must not remove the evidence. The control is there whether or not the mode is on: a person
who cannot see it cannot tell what the assistant will do.

**The loop has its own bounds.** A model that can call tools forever can spend a budget forever, and
the person watching has no way to stop a loop they cannot see. So the loop itself carries the caps —
forty turns, eight calls run together, four kibibytes of a result fed back — rather than trusting a
caller to be careful. A refusal is a **tool result** and not an end: one sentence in the `Tool`
message, so the model can adapt instead of retrying blindly, and every call writes one audit row that
carries the tool, the hash of the action, its risk class, the decision, and the length of the result —
never the result itself, because a tool's output can be a file's contents.

**The window says which bot is answering.** The request body is OpenAI's shape and has no room for a
bot, so the name travels in `x-aerie-bot`, honoured only from loopback — the same choice the model pin
made (ADR 0038): a fact about this call that the hub reads and the provider never sees. (Amended by
[ADR 0069](0069-the-window-that-started-this-hub-is-the-owner.md): the header is honoured only from the
window, which also presents its per-launch secret.) The hub uses it
to find the bot's workspace and image, and runs the turn through the loop.

**With nothing to run on, it talks.** A hub with no active machine, no data directory, or no bot of
that name forwards the request exactly as it always did. That is not an error and not a silent
degradation: a conversation that can talk and cannot act is what this product was before the tools, and
refusing the message to advertise a feature would break it to show off.

**The gate belongs to the target, and the loop waits on it.** `run` acts in the container and is not
asked about; `run_host` acts on this machine and is. The order a host call asks in is the order of the
four answers: a standing grant (a `once` grant is **spent** before it is relied on, so two calls that
race cannot both spend it), then a grant for the session, then the bot's own preference — and only
then a card, which the loop waits on. The wait is bounded at five minutes and a card nobody answers is
**not** a yes: the call is refused with a sentence saying so, because an assistant holding a queue
forever is an assistant nobody can use.

**A grant is revocable, and the revocation is one click.** `POST /privileges/revoke` deletes a standing
grant, and Settings lists every one of them with the way out beside it. A session grant says "until this
hub stops", because that is a different promise from "always".

## Consequences

- The window's chat becomes an acting assistant, and the same machinery makes remote machines work: a
  tool call is a job, and a job already knows which machine it runs on.
- The desktop must start and enrol a local agent on first run. A hub with no machine answers a tool
  call by saying so, in one sentence, rather than appearing to work.
- "Allow for this session" is not persisted, so a restart asks again. That is the cost of never writing
  a convenience grant to disk, and it is the right side to err on.
- The loop lives in the hub, so a window that closes mid-turn does not kill the turn: the request is
  finished and the transcript is whole when the window reopens.
- Every new tool is a new attack surface. The rule that contains it is that a tool must declare its
  risk class and its action shape, and the gate sees the action, not the tool's name.

## Alternatives considered

- **Execute tools in the window.** It is the shortest path and the worst one: the window would hold an
  executor, a sandbox and an audit log, and the window is the part that is replaced on every platform.
- **Let the API client execute the calls (what `/v1` does today).** Correct for an external agent that
  has its own sandbox; useless for a person typing in Aerie's own window.
- **Grant per tool instead of per action.** One card, fewer prompts, and "always allow `run`" is a
  standing permission to run anything — which is not a decision anybody can make knowingly.
- **Persist the session grant too.** It would survive a restart, so "for this session" would be a lie.
- **Turn network access on by default.** A local assistant that reaches the internet before anybody said
  it may is a data-exfiltration path with a friendly name.

## References

- [0004](0004-per-action-approval-grants.md): a grant is per action.
- [0018](0018-persistence-approval-by-hash.md): a single-use approval bound to a hash.
- [0030](0030-native-desktop-app.md): the window does not spawn processes; this is why tools run on a
  machine through the agent.
- [0041](0041-a-person-s-tailnet-a-team-s-tailnet-and-a-share-between-them.md): the network a machine is
  on, which the egress policy is applied over.
