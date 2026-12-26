//! The Aerie mark is a folded wing, and each bot wears an Exanimus helmet in its own colour.
//!
//! The window's left column is a list of personas, and a persona drawn as the same grey glyph as
//! every other is a list a person has to read rather than glance at. So the helmet has a **body**,
//! the body is the bot's colour, and the icon is that colour and nothing else about the bot.
//!
//! Both drawings carry three tokens — `var(--body)` for the body, `var(--body-shade)` for the rim
//! that gives it an edge, and `var(--body-deep)` for the accents — and all three are replaced before
//! the image is parsed. That is deliberately a substitution and not a colour filter: a filter would
//! tint the outline too, and the point of the colour is that it is the *body*, so a bot is
//! recognisable at thirty pixels rather than a silhouette.
//!
//! One image per colour is cached for the life of the window. Rendering an SVG is not free and the
//! left column repaints on every keystroke that changes a bot list; the colours are a small closed
//! set in practice, so the cache is a handful of entries.

use std::cell::RefCell;
use std::collections::HashMap;

/// The installation's default body colour: Aerie blue. Keep this equal to `aerie-blue` in
/// `ui/theme.slint`, where the primary action's fill is defined, so the mark and the buttons stay
/// one colour.
pub const DEFAULT: &str = "#3b6ea5";

/// The colours offered as chips when a bot's icon is clicked.
///
/// Eight, because they are picked by eye and a longer list is a colour wheel with extra steps. They
/// are mid-tone on purpose: the window's background is dark, and a colour that needs to be looked
/// for is not a way to tell two bots apart.
pub const PALETTE: [(&str, &str); 8] = [
    ("Blue", "#3b6ea5"),
    ("Teal", "#2f8f83"),
    ("Green", "#4b8f4a"),
    ("Amber", "#b07d2b"),
    ("Orange", "#b8613a"),
    ("Red", "#a94a4a"),
    ("Violet", "#8a5cf6"),
    ("Slate", "#5b6472"),
];

/// Aerie's folded wing mark, with the colour tokens still in it.
const MARK: &str = include_str!("../ui/aerie.svg");

/// The Exanimus helmet each bot wears, with the colour tokens still in it.
const BOT: &str = include_str!("../ui/bot.svg");

/// The token where a colour goes: the wing body or the helmet stripe and band.
const BODY: &str = "var(--body)";

/// The token for the rim that gives the body its edge.
const SHADE: &str = "var(--body-shade)";

/// The token for the accents: the wing's lower fold and the helmet's temple sensor housing.
const DEEP: &str = "var(--body-deep)";

/// How much darker the shade and deep tones are than the body colour. The packaging script applies
/// the same factors to the installed icon, so the window and the launcher cannot drift apart.
const SHADE_FACTOR: f32 = 0.84;
const DEEP_FACTOR: f32 = 0.71;

thread_local! {
    /// Bot icons by colour. The installation's mark is painted once with the default colour, so it
    /// needs no cache entry.
    static CACHE: RefCell<HashMap<String, slint::Image>> = RefCell::new(HashMap::new());
}

/// Returns the colour a bot is drawn in: its own, or the installation's blue when it has none.
#[must_use]
pub fn colour_of(stored: &str) -> String {
    let stored = stored.trim();
    if stored.is_empty() {
        DEFAULT.to_owned()
    } else {
        stored.to_owned()
    }
}

/// Returns the Exanimus helmet with its body in `colour`.
///
/// An invalid colour is not an error here: the store refuses one, and a window that somehow holds
/// one should draw the default rather than nothing at all.
#[must_use]
pub fn bot(colour: &str) -> slint::Image {
    let colour = colour_of(colour);
    if let Some(image) = CACHE.with(|cache| cache.borrow().get(&colour).cloned()) {
        return image;
    }
    let image = paint(BOT, &colour).unwrap_or_else(small_blank);
    CACHE.with(|cache| {
        cache.borrow_mut().insert(colour, image.clone());
    });
    image
}

/// Returns the installation's own mark, in the default blue: the window's title, and the app icon.
#[must_use]
pub fn mark() -> slint::Image {
    paint(MARK, DEFAULT).unwrap_or_else(small_blank)
}

/// Returns `#rrggbb` for the same colour at [`SHADE_FACTOR`], or the input unchanged when it is not
/// a colour this module can read.
#[must_use]
pub fn shade(colour: &str) -> String {
    darken(colour, SHADE_FACTOR)
}

/// Returns `#rrggbb` for the same colour at [`DEEP_FACTOR`].
#[must_use]
pub fn deep(colour: &str) -> String {
    darken(colour, DEEP_FACTOR)
}

/// Multiplies every channel of a `#rrggbb` colour by `factor`.
///
/// A value that is not a colour is passed through rather than panicking: the store refuses one, and a
/// window that somehow holds one should still draw the default rather than nothing.
fn darken(colour: &str, factor: f32) -> String {
    let hex = colour.strip_prefix('#').unwrap_or_default();
    if hex.len() != 6 {
        return colour.to_owned();
    }
    let mut out = String::from("#");
    for pair in [&hex[0..2], &hex[2..4], &hex[4..6]] {
        let Ok(value) = u8::from_str_radix(pair, 16) else {
            return colour.to_owned();
        };
        // Rounded rather than truncated, so the shade of a mid grey is not two steps off.
        let darker = (f32::from(value) * factor).round().clamp(0.0, 255.0) as u8;
        out.push_str(&format!("{darker:02x}"));
    }
    out
}

/// Parses the artwork with every colour token replaced.
///
/// `Image::load_from_svg_data` is present because the window's backend needs the SVG decoder for the
/// UI's own assets; the `slint` facade in 1.18 does not re-export it as a feature of its own. The
/// test below renders one, so a backend that stops bringing it in fails the build's tests rather than
/// the window.
fn paint(svg: &str, colour: &str) -> Option<slint::Image> {
    let document = svg
        .replace(SHADE, &shade(colour))
        .replace(DEEP, &deep(colour))
        .replace(BODY, colour);
    slint::Image::load_from_svg_data(document.as_bytes()).ok()
}

/// A one-pixel transparent image, for the case the artwork itself does not parse.
///
/// Returning nothing would make `Image` hold a null handle and Slint would draw a broken-image box;
/// a transparent pixel is a hole, which is what a missing icon should look like.
fn small_blank() -> slint::Image {
    let buffer = slint::SharedPixelBuffer::<slint::Rgba8Pixel>::new(1, 1);
    slint::Image::from_rgba8(buffer)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_chip_offers_a_body_the_artwork_can_carry() {
        // The chips are the only colours the window offers, so a chip that is not `#rrggbb` would be
        // a document that does not parse and a bot that draws nothing.
        for (name, hex) in PALETTE {
            assert!(!name.is_empty());
            assert_eq!(hex.len(), 7, "{name} is #rrggbb");
            assert!(hex.starts_with('#'));
            assert!(hex[1..].chars().all(|c| c.is_ascii_hexdigit()), "{hex}");
            assert_eq!(hex, hex.to_lowercase(), "the cache key is the stored form");
        }
        assert_eq!(colour_of(""), DEFAULT, "an uncoloured bot is blue");
        assert_eq!(colour_of("  "), DEFAULT);
        assert_eq!(colour_of("#8a5cf6"), "#8a5cf6");
    }

    #[test]
    fn the_artworks_parse_once_the_body_has_a_colour() {
        // A token that is not a valid colour, or artwork that is not valid SVG, would draw nothing at
        // all — and a missing icon looks like a layout bug, not a parse bug.
        assert!(paint(MARK, DEFAULT).is_some(), "the wing mark renders");
        for (_, colour) in PALETTE {
            assert!(
                paint(BOT, colour).is_some(),
                "the helmet renders in {colour}"
            );
        }
    }

    #[test]
    fn the_body_of_each_artwork_is_the_token_and_nothing_else() {
        // A file whose body is a fixed colour is a file whose colour never changes, which would look
        // like a cache bug for an hour. Every use of a token has to be a fill or a stroke of a shape
        // that *is* the body, because a token anywhere else colours the outline or an eye and the
        // artwork stops looking like itself.
        for (name, artwork) in [("the wing mark", MARK), ("the bot helmet", BOT)] {
            let shapes = strip_comments(artwork);
            for token in [BODY, SHADE, DEEP] {
                let uses = shapes.matches(token).count();
                assert!(uses > 0, "{name} carries {token}");
                let painted = shapes.matches(&format!("fill=\"{token}\"")).count()
                    + shapes.matches(&format!("stroke=\"{token}\"")).count();
                assert_eq!(painted, uses, "{token} in {name} is only ever paint");
            }
        }
    }

    #[test]
    fn the_packaged_icon_uses_the_same_two_factors_as_the_window() {
        // The launcher's icon is resolved by a Python script at package time and the window's by this
        // module. They are two languages and one number: if they drift, the app icon and every bot
        // icon are different colours in the same product, and nothing would say so.
        let script = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../installer/desktop/wrap-icon.py");
        let source = std::fs::read_to_string(&script).expect("the packaging script is in the tree");
        for (name, expected) in [("SHADE", SHADE_FACTOR), ("DEEP", DEEP_FACTOR)] {
            let line = source
                .lines()
                .find(|line| line.trim_start().starts_with(&format!("{name} = ")))
                .unwrap_or_else(|| panic!("wrap-icon.py has no {name}"));
            let value: f32 = line
                .trim_start()
                .trim_start_matches(&format!("{name} = "))
                .trim()
                .parse()
                .unwrap_or_else(|_| panic!("{name} in wrap-icon.py is not a number: {line}"));
            assert!(
                (value - expected).abs() < f32::EPSILON,
                "{name} is {value} in wrap-icon.py and {expected} here"
            );
        }
    }

    #[test]
    fn the_two_shades_are_darker_than_the_body_and_still_a_colour() {
        // The shade and deep tones are 0.84 and 0.71 of the body, which gives the wing and the
        // helmet a rim and accents that read on the dark window. The numbers here are the ones the
        // packaged icon carries (installer/desktop/build.sh), so the launcher and the window agree.
        assert_eq!(shade("#3b6ea5"), "#325c8b");
        assert_eq!(deep("#3b6ea5"), "#2a4e75");
        assert_eq!(shade("#ffffff"), "#d6d6d6", "the lightest body");
        assert_eq!(deep("#ffffff"), "#b5b5b5");
        assert_eq!(
            shade("#000000"),
            "#000000",
            "black has nowhere darker to go"
        );
        // A value that is not a colour is passed through rather than panicking.
        assert_eq!(shade("blue"), "blue");
        assert_eq!(deep("#12345"), "#12345");
    }

    /// Drops XML comments, so a token named in a note is not counted as a use of it.
    fn strip_comments(document: &str) -> String {
        let mut out = String::with_capacity(document.len());
        let mut rest = document;
        while let Some(start) = rest.find("<!--") {
            out.push_str(&rest[..start]);
            match rest[start..].find("-->") {
                Some(end) => rest = &rest[start + end + 3..],
                None => return out,
            }
        }
        out.push_str(rest);
        out
    }
}
