# 0046: One mark, and a colour per bot

Status: accepted; the one-artwork rule is superseded by [0071](0071-wing-mark-and-helmet-bot-icon.md).

Parent: [docs/README.md](../README.md).

## Context

The window's left column is a list of personas: Aerie, and whatever else a person named. Every row was
drawn the same way — a name and a line of detail — so telling two bots apart meant reading. The owner
asked for the obvious thing:

> It'd also be great if the bots could have an icon. […] Each bot should have a different color body
> that's selectable via color chips when the icon is clicked. The user should also be able to change
> the icons in a customize bot modal that pops up.

The installation already had an icon, and it was a *second drawing*: `installer/desktop/make-icon.py`
drew a 256×256 PNG from geometry in Python — the panel colour and a capital A. That is a second source
of truth for the product's own appearance, and it is the reason the answer to "which icon" was two
answers.

## Decision

**The product has one mark. It is one SVG with one token in it, and the token is a body colour.**

`crates/desktop/ui/aerie.svg` is the mark, traced from the owner's own drawing. Its shell is one
colour in three tones, and each tone is a token: `var(--body)` for the head, torso and arms,
`var(--body-shade)` for the rim that gives the shell its edge, and `var(--body-deep)` for the ear
rings, the antenna bead and the joint bands. None of them is a colour: the window replaces all three
with tones of the bot's `#rrggbb` before it parses the document, so the same artwork is the
installation's blue in the title bar and each bot's own colour in the column. One drawing, one file,
and the launcher installs the same file with the tokens resolved (`installer/desktop/build.sh`).

**A colour is a preference on the bot's row, like the model and the permission mode.** Migration
`0110` adds `bots.color`; empty means the installation's blue. `POST /bots/appearance` sets it, on its
own route, because `POST /bots` writes the whole bot and a chip that sent only a colour would clear the
model and the instructions. The value is `#rrggbb` and nothing else: it is a cache key and it goes into
a document, so a free string would be a string a person could put a `"` in.

**The icon is the control.** Clicking a bot's icon opens the customize panel, which shows the mark at
the size the column draws it and larger, and offers eight chips. A chip is the whole interaction: the
colour is written and the icon changes. There is no Save, because a colour is its own confirmation.

**A filter would have been simpler and wrong.** Slint can tint an image, but a tint applies to the
whole drawing: the shell, the visor and the eyes would all become the bot's colour and the robot would
become a silhouette. The colour is the *body* because that is what stays readable at twenty-six pixels.

## Consequences

- Two bots in one installation are told apart at a glance, and a person can say "the blue one".
- The window depends on Slint's SVG decoder. That is already in the binary — the winit backend needs it
  for the UI's own assets — so the mark costs no new dependency, and a test renders one so a backend
  that stops bringing the decoder in fails the build's tests rather than the window.
- Icons are cached per colour for the life of the window. Rendering an SVG is not free and the left
  column repaints on every change; the colours in use are a small closed set.
- The packaging installs a **scalable** icon instead of a 256-pixel bitmap, so every launcher size is
  the real artwork. `installer/desktop/make-icon.py` is gone: it was the second drawing.
- The mark is 2:3 and a launcher wants a square, so the square is a **wrapper**: a tile on the panel
  colour with the mark centred in it, produced at package time from the same file. The artwork is
  never cropped, stretched or padded on white, and there is still one drawing.
- The tray names the installed icon, so the launcher and the tray are the same drawing.
- The artwork is a trace, so its shapes are paths rather than interactive ones. That is why the colour
  lives in three tokens and not in one recolourable group.

## Alternatives considered

- **A colour wheel.** More choices, and a decision about a value nobody wants to make. Eight chips
  picked by eye are a list a person can compare.
- **One icon per bot from a set of shapes.** It multiplies the artwork, and a colour is already enough
  to tell two rows apart in a 232-pixel column.
- **Store the colour on the conversation.** A conversation is not what a person recognises; the bot is.
- **Tint the installation's blue with a hue rotation.** It looks cheap, it makes every non-grey colour
  a compromise, and it cannot express the light shell staying light.

## References

- [0030](0030-native-desktop-app.md): the window is native, and its assets are compiled in.
- [0045](0045-the-assistant-works-in-its-own-container.md): a bot is a thing with its own container,
  and this is the row that names it.
- `crates/desktop/src/icon.rs`: the substitution, the palette, and the cache.
