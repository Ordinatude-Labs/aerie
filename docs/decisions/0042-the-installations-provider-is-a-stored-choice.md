# 0042: The installation's provider is a stored choice, and a base URL has one shape

Status: accepted.

Parent: [docs/README.md](../README.md).

## Context

A person configured a provider in the window, restarted the application, and found their settings
apparently gone. Nothing had been deleted: the row was in the store the whole time. Two things made it
look lost, and one of them was a real fault.

**Nothing recorded which provider the installation uses.** `installation_provider` — the provider the
hub loads at start — took `providers::list`, which is `ORDER BY name`, and picked the first enabled
row. An installation with two providers therefore answered with whichever name sorted first, which is
not a decision anybody made. On the installation this was found on, an early `default` row (saved with
the endpoint `https://api.neuralwatt.com/v1/chat/completions`) shadowed a later `neuralwatt` row
(`https://api.neuralwatt.com/v1`), so the provider that was configured was never the one used. The
clipboard-shape endpoint is the second fault: the hub appends `/chat/completions` itself, so a pasted
URL that already ends in it asks for the path twice and every request is a 404 that reads like the
provider is down — which is the `{"detail":"Not Found"}` a person sees.

**The window restored nothing into the form.** The Settings fields were filled only when a row was
clicked. A window that opened afresh showed an empty form beside a saved list, which looks like
settings that were lost, and the panel never said which provider was in use.

## Decision

**The provider an installation answers with is a choice, stored.** Saving a provider from the window —
or naming one in the first run — records its name under the `provider` settings key. Resolution is one
function, `providers::active`, used by every reader:

1. the stored choice, when that provider still exists and is enabled;
2. otherwise the most recently **updated** enabled provider, which is the last one somebody edited;
3. otherwise the first enabled provider in name order.

A provider saved **disabled** clears the choice rather than shadowing it, because a provider somebody
turned off must not answer. The fallback exists for installations that predate this record; a tie in
`updated_at` falls back to name order, which is arbitrary but deterministic and never a second
disagreeing answer — there is only one function.

**A stored row is repaired, and every writer normalises.** Fixing the write path is not enough for
the installation that already holds `…/v1/chat/completions`: the row is what the router reads on every
message, and a chat routed to it answers 404 no matter which provider the person chose. Migration `0105`
cuts the path off the rows that are already stored, and `providers::add` and `providers::update` apply
the same rule, so the CLI and the first run cannot write the shape the window now refuses.

**A model two providers serve is answered by the chosen one.** `pin_for_model` turned a model name
back into `(provider, model)` by taking the first enabled provider in **name order**, so a person
picking a model from the window could have their message sent to a provider they had not chosen.

**A base URL is stored in one shape: the part a client appends to.** `clean_base_url` trims, drops a
trailing `/`, and cuts a trailing `/chat/completions` or `/completions`; both the first run and the
window's save normalise with it before validating. One stored shape is better than a rule a person has
to know about an endpoint they copied from documentation.

**The window shows what is configured.** The read reports `active`, the active row is labelled "in
use", and its values fill the form. The key is still never read back, so that field stays empty with a
sentence saying the stored one is kept.

## Consequences

- The list of providers is no longer a ranking. A person who has two can say which one answers, and
  the answer survives a restart — which is what "my settings" means.
- The first run records its provider as the choice, so an installation configured through the setup
  page has one from the start.
- An operator who moves a provider by editing the store directly, without touching `updated_at`, loses
  the fallback's preference for it: the rule is "most recently updated", and that is the column that
  says so.
- A base URL that ends in `/v1/chat/completions` is no longer stored as typed. A person who really
  meant a path the client must not append to would need a provider kind that says so, which does not
  exist; every kind this hub serves is OpenAI-shaped.
- The CLI's `store_provider_config` and the admin page's "stored versus running" comparison use the
  same function, so the terminal, the window, and a request without a pin can no longer disagree
  about which provider this installation is.

## Alternatives considered

- **Keep name order and tell people to name their provider carefully.** It is a rule nobody can see,
  and it silently ignores what they configured.
- **A `selected` column on `model_providers`.** It is the same fact with a migration and a second
  invariant to keep (exactly one row true); one settings key is one row by construction.
- **Prefer the most recently updated provider and no stored choice.** Then editing any provider moves
  the installation's endpoint, which is a surprise in the other direction.
- **Refuse a base URL that ends in `/chat/completions`.** A refusal makes the person edit a string
  they copied correctly; cutting it back stores what they meant.

## References

- [0019](0019-model-providers-and-grants.md): a provider is a per-user record, and sharing is a grant.
- [0036](0036-the-router-picks-the-cheapest-capable-model.md): the router's choice, which this is not.
- [0037](0037-the-window-changes-the-installations-provider.md): the window's write, which now also
  records the choice.
