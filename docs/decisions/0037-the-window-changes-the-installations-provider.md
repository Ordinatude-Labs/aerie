# 0037: The window changes the installation's provider, and the change is a loopback write

Status: accepted. Closes the settings surface of the window. The loopback-only rule below is
amended by [ADR 0069](0069-the-window-that-started-this-hub-is-the-owner.md): the window proves it
is the window with its per-launch secret, and a loopback peer is no longer an owner by address.
The "an empty key means keep the stored one" rule is amended by
[ADR 0070](0070-moving-a-provider-to-another-host-needs-its-key-again.md): it applies only to a
same-host edit; moving to a different host requires the key again and clears stored headers.

Parent: [docs/README.md](../README.md).

## Context

The first run is the one page a hub serves before it has an owner (ADR 0022), and it is where the
model provider is entered: a name, a base URL, the models, and a key. After that page, the provider
was reachable only from a terminal — `aerie-hub provider add`, `provider update`, and the admin
route that needs a setup token issued at the hub's own console.

That is the wrong shape for the mistake people actually make. A key is pasted wrong, or rotated, or
the vendor changes its base URL. The window is the thing in front of the person at that moment, and
it could say that the provider was stored and not in use, and nothing else. The window could not show
the endpoint it was answering with, could not replace the key, and could not turn a provider off.
The remedy was "open a terminal", which is the reason the first-run page exists at all.

The window is not an administrator, and the rule the surfaces follow is that a surface cannot act on
what it shows (ADR 0032). A write breaks that rule, so the question is what makes this one safe:
what authority it carries, who can reach it, and what it must never become.

## Decision

The installation's provider is readable and writable from the window over one loopback route,
`GET` and `POST /providers`, with three properties:

1. **The peer must be on this machine.** The check is `peer.ip().is_loopback()`, the same one the
   rename and the first-run page use. A window that started the hub is on that machine by
   construction, so a phone or a browser on the network reaches nothing. This is a write that is
   available exactly where the person already has the files.
2. **The credential is sealed before the row is written, and is never read back.** The route takes a
   plaintext key, seals it with the installation's master key (ADR 0033),
   and answers with `has_key: true` or `false`. No response carries the value or its length, so a
   page that could show it does not exist.
3. **An empty key means "keep the stored one".** Correcting an endpoint must not require having the
   key to hand, and a save that silently dropped a credential would be the worst of both.

The route checks what the first run checks, before it writes: the name, an address that is `https` or
loopback, at least one model, and a key whenever the endpoint is remote. A refusal is the sentence
the chat path would have given later, said now, in the window.

The change applies to the next message. A chat request from the window names `auto`, and the router
reads the provider rows for every such request (ADR 0036), so nothing is restarted: the reason the
`stored` and `running` pair existed at all was the endpoint the process took at start, and the routed
path removed that.

Disabling is a switch and not a delete: the row and its sealed key stay, and the provider is skipped
by the router until it is turned on again.

## Consequences

- A person who mistyped a key fixes it in the window they are looking at, and the next message
  works. The failure mode that made them open a terminal is gone.
- A second account on the same machine can change the installation's provider, because the check is
  the machine and not the account. That is the rule the rename already follows on a single-owner
  installation, and it is stated here rather than assumed.
- The admin route and the setup token keep their job: adding a *secret* provider from a browser tab
  elsewhere is still a decision a tab is not trusted with (ADR 0021). This route is narrower and
  nearer: one installation, one model endpoint, on the machine the hub runs on.
- The window holds the plaintext key for the length of one call and does not keep it: the field is
  cleared after a save, and a click that selects a provider fills it with nothing, because the value
  it would fill is one the hub does not send.

## Alternatives considered

- **An admin key or a setup token in the window.** The window would have to store a credential to
  edit a credential, and a window that holds an admin key is a larger surface than the machine's own
  user. The loopback rule is already how the window reads and how the chat route trusts it.
- **Restarting the embedded hub after a save.** It would work and it would lose the conversation, the
  queue, and every open surface, to change one URL. The routed chat path made it unnecessary.
- **Editing the row from the window by shelling out to `aerie-hub provider update`.** The desktop
  binary is not allowed to spawn the hub's command line (ADR 0030), and a subprocess would need the
  key on an argument list.

## References

- [0021](0021-provider-setup-token.md): adding a provider from a tab needs a token from the terminal.
- [0022](0022-first-run-setup.md): the first-run page.
- [0030](0030-native-desktop-app.md): the native window and its embedded hub.
- [0032](0032-a-loopback-peer-is-the-owner-on-the-chat-route.md): a loopback peer is the owner.
- [0033](0033-the-master-key-lives-in-the-platform-store-when-one-can-hold-it.md): where the key is.
- [0036](0036-the-router-picks-the-cheapest-capable-model.md): the router reads the rows per request.
