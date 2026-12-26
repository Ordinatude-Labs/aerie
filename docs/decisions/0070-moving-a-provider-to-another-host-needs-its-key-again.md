# 0070: Moving a provider to another host needs its key again

Status: accepted. Amends [ADR 0037](0037-the-window-changes-the-installations-provider.md). Fixes
[#1524](https://github.com/Ordinatude-Labs/aerie/issues/1524).

Parent: [docs/README.md](../README.md).

## Context

ADR 0037 decided that an empty key in a provider edit means "keep the stored one", so a person
could correct an endpoint or the model list without having the key to hand. That rule is right for
a same-host edit and dangerous across hosts: a forged loopback write (or any edit that changes the
base URL) could point the provider at another host and the hub would carry the sealed credential
there on the next call. The model-discovery route had the same shape: a body naming a saved
provider, an arbitrary base URL and an empty key opened the stored credential and sent it to that
base URL.

Stored extra headers are credentials too. ADR 0037 kept them when an edit named none, so a host
move would carry an old `api-key` or gateway token to the new endpoint.

## Decision

**An empty key keeps the stored one only when the host stays the same.** The comparison is the
parsed host, not the raw URL string: scheme, port, path, query and fragment are ignored, host names
are compared case-insensitively, and IPv6 literals are parsed so compressed and expanded spellings
match. An http to https change on the same host is a same-host edit that keeps the stored
credential. An https to http downgrade is treated as a host move and requires the key again, and a
plaintext http endpoint is refused unless its host is loopback; model discovery validates the
transport rule before it opens a stored credential, so a downgrade cannot send a sealed key in
clear. URLs with userinfo, a backslash, whitespace or a control character have no comparable host
and fail closed.

- If an edit changes the host of an existing provider that has a stored credential and names no
  key, it is refused with a sentence telling the person to enter the key again. Nothing is written.
- A same-host edit with no key keeps the stored credential as before; correcting a path or a port
  stays invisible to the person.
- A host change that names a new key seals and stores that key, and clears the stored extra
  headers unless the request names a new header set. A same-host edit with no headers keeps the
  stored ones.
- The model-discovery route (`POST /providers/models`) applies the same host rule: a named saved
  provider with a stored credential cannot be queried at a different host without a re-supplied
  key. A same-host discovery with no typed key still uses the stored key.
- A provider with no stored credential (for example a loopback endpoint that needs no key) can
  move between loopback hosts without a key; a move to a remote host still fails the existing
  "a remote endpoint needs a key" check.

## Consequences

- Fixing a provider URL or a model list on the same host is unchanged.
- A person who deliberately changes the provider's host must paste the key again. That is one
  extra field on a rare action, and it is what stops a silent repoint from exfiltrating a sealed
  credential.
- The discovery button no longer forwards a stored credential to whatever base URL the form holds
  until the person has typed a key for that host.
- Old host headers do not travel to a new host; an Azure-style provider that needs a header after
  a host move must have the new header entered in the same save.

## Alternatives considered

- **Compare the raw base URL string.** A trailing slash, a changed path or a different case would
  force a key re-entry for an edit that is effectively the same endpoint, and a URL spelling
  difference would not express the security boundary. The host is the boundary.
- **Refuse every empty-key edit.** That would make correcting a path require the key on every
  provider, including a local one with no key at all, and it does not match the person's mental
  model of fixing a typo in the model path.
- **Keep the headers on a host move.** A header is often a second credential; carrying it to a new
  host is the same mistake as carrying the key.

## References

- [#1524](https://github.com/Ordinatude-Labs/aerie/issues/1524): hub owner routes trusted any
  loopback caller and a provider repoint could exfiltrate its key.
- [ADR 0037](0037-the-window-changes-the-installations-provider.md): the empty-key keep rule this
  amends.
- [ADR 0069](0069-the-window-that-started-this-hub-is-the-owner.md): the window secret that stops
  a forged caller from making the edit in the first place.
- `crates/hub/src/provider_config.rs` (`url_host`, `same_host`, `scheme_downgraded`, `update`,
  `models`) and `crates/hub/src/provider.rs` (`models_target`).
