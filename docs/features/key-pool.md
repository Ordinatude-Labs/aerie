# Key pool

Status: built. The window route (ADR 0069), the store cap/per-model/rate reads, automatic quarantine, per-key rate limits, key testing, a live Settings → Providers → Key pool summary, and a Manage keys drawer with expanded rows, cap editing, rate editing, pause-with-reason, and per-model usage are in the window.

A provider has one credential by default. A **key pool** adds more credentials for the same
endpoint, so a rate limit, a rotation, or one bad key does not stop the whole installation. The pool
is additive, and it is deliberately not a permission: it chooses which credential pays for a call,
never who may make one.

The design is a **Manage keys** drawer opened from Settings → Providers, scoped to one provider. The
provider form stays where it is; the drawer is for the pool.

Visual concept: [key-pool.html](../architecture/assets/key-pool.html), with a
[still](../architecture/assets/key-pool.png), the native drawer
[here](../architecture/assets/key-pool-native.png), and an
[expanded row](../architecture/assets/key-pool-drawer-expanded.png).

## What a person needs to know at a glance

- Which keys are healthy, disabled, quarantined, or over a cap.
- Which key will make the next call, and why.
- What each key has spent today and this month against its caps.
- What went wrong with a quarantined key, and how to put it back.
- That a non-empty pool means the provider's own key above is **not** used. If every pool key is
  unavailable, requests are refused rather than silently falling back to a key a person retired.
- That a key value is written once and never read back.

## Where it lives

```
Settings → Providers → [provider selected] → Manage keys
```

The provider page keeps:

- **Configured providers** — the list of endpoints.
- **Provider details** — name, base URL, API key, models, headers, enabled.
- **Key pool** — a summary row: `3 keys · 2 healthy · 1 quarantined · Next: prod-2` and
  **Manage keys**.

The summary row is enough for a person who never opens the drawer. It must say **provider key in
use** when the pool is empty, and **pool in use; provider key is not used** when it is not.

## The drawer

| Area | Content |
|---|---|
| Header | Key icon, **Key pool**, provider name and base URL, close |
| Health strip | Healthy / quarantined / disabled / at cap, and the next key the router will choose |
| Key table | One row per key: status, label, today's tokens, month cost, last used, actions |
| Expanded row | Per-model usage today, last error, quarantine end, cap reset, key id |
| Add key | Label, credential, daily token cap, monthly cost cap; **Add key** |
| Footer | “Keys are sealed. The window never reads a value back. Every change is audited.” |

The drawer is read/write for the owner. A bot cannot manage keys, and no key value is ever returned
to the page or a model.

## Key states

The order matters because one key can satisfy several conditions:

1. **Disabled** — a person turned it off. The row stays, with its usage and history.
2. **Quarantined** — `quarantined_until` is in the future. It is skipped; it is not deleted.
3. **Over daily cap** — `tokens_per_day > 0` and today's tokens have reached it.
4. **Over monthly cap** — `micros_per_month > 0` and this month's cost has reached it.
5. **Healthy** — enabled, not quarantined, under both caps.
6. **Never used** — healthy but `last_used_at` is absent.

The pool's next key is the healthy key with the oldest `last_used_at`, so a pool spreads calls
without a cursor. The panel says “Next: prod-2 · least recently used” and explains a refusal in a
sentence when no key is available.

The panel must not use colour as the only signal: each state has a word and a short reason.

## Caps

- **Requests per minute** is a rolling window over calls that left the hub within the last minute.
  Zero means no limit. A slot is reserved before the request leaves, so a burst cannot all read the
  same count and exceed the cap.
- **Daily token cap** is input + output tokens per UTC day. Zero means no cap.
- **Monthly cost cap** is the provider-priced cost per calendar month. Zero means no cap.
- A cap is a **skip** rule: the next call chooses another healthy key. It is not a refusal until
  every key is unavailable.
- A cap is not a budget: the installation still has the provider's own budget and grant rules.
- A zero cost is shown as **“cost not reported”** when the model is unpriced, not as “free”. The
  ledger stores zero when the price is unknown; the panel must not claim a free call.

## Add a key

The form is inline at the bottom of the drawer, not a second modal:

- **Label** — unique within the provider, e.g. `prod-2`.
- **Credential** — a password field; paste or type; never prefilled.
- **Daily token cap** — optional; blank is no cap.
- **Monthly cost cap** — optional; dollars in the field, micros in the store; blank is no cap.
- **Add key** — the only primary action.

On save, the credential is sealed before the row is written and the response returns only the new
row's label/status. The field clears. The panel says “Stored. The value cannot be shown again.”
There is no copy or reveal action.

## Actions

| Action | State | Confirmation |
|---|---|---|
| **Disable** / **Enable** | any key | none; the row says what changed |
| **Clear quarantine** | quarantined | none; the error stays in the expanded row as history? It is cleared by the store; show “last error” until the next use |
| **Pause 15 minutes** | healthy | optional reason; a person may take a key out without disabling it |
| **Remove** | any key | typed confirmation or a dialog naming the label; usage rows are kept |
| **Edit caps** | any key | inline fields; a new store call`set_caps` is required; audit it |

Removing a key is not a budget reset: the usage rows stay; they are simply no longer attached to a
live key. Re-adding a key with the same label is a new credential and a new row.

## The API

The window needs a small read/write surface; the store functions already exist for most of it.

```text
GET  /providers/keys?provider=<name>
POST /providers/keys
     { "action": "add", "provider": "...", "label": "...", "credential": "...",
       "tokens_per_day": 0, "micros_per_month": 0, "requests_per_minute": 0 }
     { "action": "enable|disable|clear|remove|pause|set_caps|set_rate|test", "id": "...", ... }
```

The read returns:

```json
{
  "provider": "OpenAI",
  "provider_key_in_use": false,
  "keys": [{
    "id": "...", "label": "prod-1", "enabled": true,
    "tokens_per_day": 200000, "micros_per_month": 25000000,
    "today": {"calls": 18, "input_tokens": 30000, "output_tokens": 12000,
              "cost_micros": 412000, "unpriced": false},
    "month_cost_micros": 4120000,
    "quarantined_until": null, "last_error": null,
    "last_used_at": 0, "next": false,
    "status": "healthy"
  }],
  "next_key_id": "...",
  "message": ""
}
```

Rules:

- Window and owner only (loopback plus the per-launch secret, ADR 0069), like the other provider settings.
- No credential or sealed value is ever returned.
- Every write is audited as `provider.key.add`, `provider.key.enable`, `provider.key.disable`,
  `provider.key.clear`, `provider.key.pause`, `provider.key.remove`, or `provider.key.caps`, with
  the provider, label, key id, and outcome — never the value.
- A failure that would leave the pool empty is not special-cased: an empty pool returns to the
  provider's own key, and the panel says so.
- `next` in the read is the key the router would choose now, so the row marked “Next” and the actual
  selection cannot disagree.

## Empty and blocked states

**Empty pool**

> No pool yet. Requests use the provider key above. Add a second key to spread rate limits and
> survive a rotation.

The add form is open and the provider key is not shown.

**Pool exists, no usable key**

> Every key is disabled, quarantined, or over its cap. Requests are refused rather than falling back
> to the provider key. Clear a quarantine, raise a cap, or add a key.

The table still lists every key, with the exact reason. The primary action is **Add key**; the
secondary is **Clear quarantine** on a quarantined row.

**Pool exists, some usable**

> Pool in use. The provider key above is ignored while at least one key is healthy.

**Unpriced usage**

> Cost is not reported for this model. The cap reads the token count; the monthly cost bar is
  unavailable.

## Accessibility and safety

- The drawer traps focus, Escape closes it, and the close control has an accessible name.
- Each row is a real table row with a keyboard-reachable action menu; no action is hover-only.
- Cap bars carry a text value (`42k / 200k tokens`) and a percentage; they are not the only value.
- The credential field is a password field, has no autocomplete, and is cleared on success or close.
- No key value appears in a log, a tool result, the audit chain, or a copied label.
- The panel does not poll secrets. It refreshes usage on open and after a write, or every 5 seconds
  while the drawer is open if a call is running.

## Acceptance criteria

- A person can add a key with both caps, see it selected as next, and watch today's tokens and month
  cost advance.
- A quarantined key is skipped, its reason and end are visible, and **Clear** returns it to service
  only after the store accepts the write.
- A pool whose every key is unavailable refuses a call with a sentence; it never silently uses the
  provider's own key.
- The read route returns no credential or sealed value, and the write route rejects a bot/API key.
- A cap of zero says “no cap”; an unpriced model says “cost not reported”.
- Removing a key keeps its usage rows; the pool returns to the provider key only when the last key
  is gone.
- The drawer and every action are reachable by keyboard, and the state is a word as well as a
  colour.

## Landed and open

Landed: automatic quarantine of the chosen key on 401/403 (one hour) or 429 (five minutes), a
rolling per-key request rate reserved **before** the request leaves, per-model usage in the
expanded row, cap editing, rate editing, pause-with-reason, key testing, the write-only add path,
and the `Manage keys` drawer.

A Test action asks `/models` first. When the endpoint has no model list (404/405), it makes one
one-token completion with the provider's first model, so a server that serves chat but not the list
route is not reported as a bad key. A 401/403 on either probe quarantines the key.

A reservation is the call row itself: it is written when the key is chosen and completed when the
reply arrives, so two calls that start together cannot both take the last slot in a rolling minute.
A call that never reaches the provider still holds its slot for one minute, which is the
conservative side of the same window. A turn that was already running checks its key before each
model call; if another call quarantined it, the turn stops at that boundary instead of spending the
bad credential again.

Open: a distinct "quarantine cleared" history row. The automatic quarantine covers the routed chat,
the pass-through tool loop, and key testing; a provider's own key has no pool row and is untouched.
