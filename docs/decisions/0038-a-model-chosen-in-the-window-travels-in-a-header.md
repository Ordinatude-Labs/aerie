# 0038: A model chosen in the window travels in a header, and a bot's instructions travel as a system turn

Status: accepted. Closes the bot and vault surfaces of the window.

Parent: [docs/README.md](../README.md).

## Context

Two things arrived at once and they pull in opposite directions.

The window now has a model picker, because a person running two models wants to say which one answers
this question. But ADR 0013 is explicit that a client's body selects no destination: the hub's
configuration is the destination, and a model name in the body is a name the *provider* is asked for.
If the window put its choice in the body, every remote client would gain provider selection as a side
effect of a field it already sends.

The window also lists bots, and a bot is a persona: a name, a model, and the instructions it answers
under. The instructions have to reach the model, and the transcript a person reads must not gain a
system turn they never typed.

## Decision

**A chosen model travels in `x-aerie-model`, and only a loopback peer may use it.** The header is the
window's own claim: a person at the machine the hub runs on, choosing the model that spends their own
budget. It is honoured only where `peer.ip().is_loopback()`, so a client on the network gains nothing
by sending it. (Amended by [ADR 0069](0069-the-window-that-started-this-hub-is-the-owner.md): the
header is honoured only from the window, which also presents its per-launch secret.) The model is applied as a **pin for one call** — `route::choose_pinned` sets
`limits.pin` after the installation's policy, and every other rule still runs: a model the grants do
not admit, or that the residency requirement excludes, is refused with the reason rather than answered
because somebody picked it. Nothing is stored, so the next call without the header is cheapest again.

**A bot's instructions are a system turn, sent and not stored.** The window prepends the selected
bot's instructions to the conversation it sends and keeps them out of the transcript, so the record a
person reads is what was said. The hub sees an ordinary system message, which is what every
OpenAI-compatible provider expects.

**A bot is a row, and its vault is a scope.** `bots` is a name, a model (empty means the router
chooses), the instructions, and an enabled flag. A conversation is held with one, so switching bots in
the window switches the conversation rather than carrying the last one's turns across.

A secret lives in one of three vaults — `bot`, `team`, `hub` — because a secret has three kinds of
owner, and the visibility rule is one query: a bot reaches **its own vault, the installation's, and
the vaults of the teams the person talking to it is an active member of**, and no others. That last
clause is the important one: a team secret reaches a bot because a member of the team is talking to
it, not because the bot exists.

The value is sealed with the master key before the row is written and is **never returned** — not by
the window, not by the route, not by the command line. A share **moves** the entry and keeps its
ciphertext, so a promoted secret does not exist twice with two values that drift, and it refuses to
overwrite a name the destination holds.

## Consequences

- The window can say which model answers, and the rule that a remote client selects no destination is
  untouched. Two claims that look alike stay apart because they arrive in different places.
- A pin from the picker can be refused. That is the point: the picker offers what the installation
  stores, and a model that is inadmissible gets the sentence the router would have given.
- A bot is not a permission. Its model is a request, its instructions are a message, and its vault is
  a namespace. Nothing about a bot widens what the person talking to it may do.
- A value never reaches a model. Conversational retrieval of a stored secret therefore needs the tool
  loop — a bot asking the injector for a value for a command — and is not built. Saying so is better
  than a chat that prints a secret into a transcript.
- The window's three columns are the product's shape: bots are navigation, the conversation is the
  work, files and secrets are the context, and settings is where a person changes a fact once.

## Alternatives considered

- **Put the model in the body and route on it.** One field, no header, and every API client gains
  provider selection, which is the thing ADR 0013 exists to prevent.
- **A stored pin per conversation.** It makes the picker a setting a person has to remember to undo,
  and it writes a per-message choice into a table that outlives the message.
- **Per-bot secret tables.** Three tables answer "what may this bot reach" with three queries that
  must agree; one scope column answers it with one, and the visibility rule is the same sentence
  whichever vault a secret is in.
- **Copying a secret to another vault on share.** A copy is two values that drift, and a rotation that
  updates one of them is a defect nobody sees until a deploy fails.

## References

- [0013](0013-a-passthrough-request-goes-to-the-configured-provider.md): the configured provider is the destination.
- [0032](0032-a-loopback-peer-is-the-owner-on-the-chat-route.md): a loopback peer is the owner.
- [0033](0033-the-master-key-lives-in-the-platform-store-when-one-can-hold-it.md): where the key is.
- [0036](0036-the-router-picks-the-cheapest-capable-model.md): the router's rules, including the pin.
- [0037](0037-the-window-changes-the-installations-provider.md): the window's loopback write.
