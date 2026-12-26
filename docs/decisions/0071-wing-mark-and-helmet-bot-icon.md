# 0071: A folded wing for Aerie, and an Exanimus helmet for each bot

Status: accepted. Supersedes the one-artwork rule of
[0046](0046-one-mark-and-a-colour-per-bot.md). The colour preference, the customize panel, the
palette, and the cache from 0046 stay.

Parent: [docs/README.md](../README.md).

## Context

ADR 0046 used one drawing for the installation and for each bot. That drawing was a 2:3 robot. The
owner then supplied the updated brand artwork: a square folded-wing mark for Aerie, and a square
Exanimus helmet for the bots. The product identity and the bot identity are now two drawings, and a
bot's colour belongs only to the helmet.

Both drawings already carry the three tokens from 0046: `var(--body)`, `var(--body-shade)`, and
`var(--body-deep)`. The window resolves the tokens before it parses the SVG. The launcher resolves
the same tokens at package time.

## Decision

**Aerie has one mark, and a bot has one icon.** `crates/desktop/ui/aerie.svg` is the folded wing.
`crates/desktop/ui/bot.svg` is the Exanimus helmet. Both are square (1:1).

**The wing is the product identity.** The title bar draws the wing in the installation's blue. The
packaged launcher icon draws the same wing, wrapped in a square tile on the panel colour by
`installer/desktop/wrap-icon.py`.

**The helmet is the bot's identity.** Each bot row draws `bot.svg` in that bot's colour. The
Customize panel shows the same helmet at 64 px and 30 px beside the eight colour chips. The title
bar does not use a bot's colour.

**The tokens keep one arithmetic.** Both drawings use `var(--body)` for the body, `var(--body-shade)`
for the rim, and `var(--body-deep)` for the accents. `crates/desktop/src/icon.rs` applies the 0.84
and 0.71 factors to the body colour. `installer/desktop/wrap-icon.py` applies the same factors, and
a test asserts the two values.

## Consequences

- The window needs no new drawing system. It substitutes the same three tokens in each of the two
  SVGs.
- The wing and the helmet have fixed highlight colours beside the tokens. A bot colour changes the
  helmet body and accents and leaves the visor, the ivory shell, and the cyan sensor highlights
  intact.
- The launcher still installs one scalable SVG wrapped in a tile. The tile and rounded corners stay
  the wrapper's job, and the artwork is never stretched or cropped.
- `icon::mark()` returns the wing. `icon::bot(colour)` returns the helmet in that colour.
- The title bar frame, the bot row frame, and the Customize previews are square because the
  drawings are square.

## Alternatives considered

- **Use the wing for both the product and the bots.** It would remove the bot identity from the
  list, and a colour would have to carry the whole difference between personas.
- **Use the helmet for both the product and the bots.** It would make the installation look like a
  bot and bring back the product/agent ambiguity.
- **Use one recolourable group instead of three tokens.** It would colour the entire helmet,
  including the visor and the highlight, and turn the artwork into a silhouette.

## References

- [0046](0046-one-mark-and-a-colour-per-bot.md): one mark, and a colour per bot.
- `crates/desktop/ui/aerie.svg`, `crates/desktop/ui/bot.svg`: the two artworks.
- `crates/desktop/src/icon.rs`: token substitution, palette, and cache.
- `installer/desktop/wrap-icon.py`: tile wrapper and token resolution for the launcher icon.
