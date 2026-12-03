# Glossary

Plain-language meanings for the words the window uses. Each entry links to the page that says what
is built and what is not.

| Word | What it means |
|---|---|
| **Bot** | One named assistant with its own instructions, model, workspace, and conversation. A bot is a row, not a copy of the program. See [the desktop app](desktop-app.md#bots). |
| **Squad** | A named set of bots that share a task board and a workspace. A bot belongs to one squad at a time. See [bot squads](../features/squads.md). |
| **Supervisor** | The one member of a squad who decomposes work, assigns tasks, and reports back. The role is a label: it grants no permission. See [bot squads](../features/squads.md#what-is-decided-and-built). |
| **Board** | A squad's list of tasks. Each task has one owner, a state, a priority, and the evidence it produced. See [the task board](board.md). |
| **Profile** | The answer to "How do you work?": which bots exist and which surfaces the window draws. It is a template, not a lock. See [usage profiles](profiles.md). |
| **Pack** | Signed content that proposes roles, task types, prompts, and checklists. It grants nothing, and installing one is a proposal a person approves. See [domain packs](packs.md). |
| **Routine** | A prompt with a schedule and a per-run budget cap. It runs through the same tools and gate as a conversation, read-only unless it declares a write. See [routines](routines.md). |
| **Lab** | The machines and exclusive resources a squad books for work. A lock records the holder and an end; it cancels nothing. See [the lab](lab.md). |
| **Connector** | One external host reached through a named row, with a scope, operations, and a credential reference. An assignment, never a role, is the authority. See [connectors](connectors.md). |
| **Gate** | The check that decides whether a tool call may run. A role never changes it, and a refusal spends nothing. See [tools](tools.md). |
| **Budget** | A cap on tokens or money that refuses a call before it is spent. A bot has a budget; a squad's pool is the cap across its bots. A fresh installation has none and runs uncapped until one is set. See [the desktop app](desktop-app.md#bots). |

## How the words fit together

A **profile** creates ordinary **bots** and places the ones it names in a **squad**. The squad's
**supervisor** hands work out on its **board**, and the bots may use a shared workspace, **routines**,
a **lab**, and **connectors**. Every tool call still passes the **gate**, and a **budget** can refuse
it before it is sent. A **pack** only proposes content; it never turns any of this on by itself.
