//! The Aerie mark, and one coloured copy of it per bot.
//!
//! The window's left column is a list of personas, and a persona drawn as the same grey glyph as
//! every other is a list a person has to read rather than glance at. So the mark has a **body**, the
//! body is the bot's colour, and the icon is that colour and nothing else about the bot.
//!
//! The artwork is one SVG with a single token in it — `var(--body)` — which is replaced before the
//! image is parsed. That is deliberately a substitution and not a colour filter: a filter would tint
//! the shell and the visor too, and the point of the colour is that it is the *body*, so a bot is
//! recognisable at twenty pixels.
//!
//! One image per colour is cached for the life of the window. Rendering an SVG is not free and the
//! left column repaints on every keystroke that changes a bot list; the colours are a small closed
//! set in practice, so the cache is a handful of entries.

use std::cell::RefCell;
use std::collections::HashMap;

/// The installation's default body colour: Aerie blue.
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

/// The artwork, with the body token still in it.
const MARK: &str = include_str!("../ui/aerie.svg");

/// The token the artwork uses where a bot's colour goes.
const BODY: &str = "var(--body)";

thread_local! {
    /// Icons by colour, and the one this window was given as its own mark.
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

/// Returns the mark with its body in `colour`.
///
/// An invalid colour is not an error here: the store refuses one, and a window that somehow holds
/// one should draw the default rather than nothing at all.
#[must_use]
pub fn bot(colour: &str) -> slint::Image {
    let colour = colour_of(colour);
    if let Some(image) = CACHE.with(|cache| cache.borrow().get(&colour).cloned()) {
        return image;
    }
    let image = render(&colour).unwrap_or_else(small_blank);
    CACHE.with(|cache| {
        cache.borrow_mut().insert(colour, image.clone());
    });
    image
}

/// Returns the installation's own mark, in the default blue: the window's title, and the app icon.
#[must_use]
pub fn mark() -> slint::Image {
    bot(DEFAULT)
}

/// Parses the artwork with the body token replaced.
///
/// `Image::load_from_svg_data` is present because the window's backend needs the SVG decoder for the
/// UI's own assets; the `slint` facade in 1.18 does not re-export it as a feature of its own. The
/// test below renders one, so a backend that stops bringing it in fails the build's tests rather than
/// the window.
fn render(colour: &str) -> Option<slint::Image> {
    let document = MARK.replace(BODY, colour);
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
    fn the_artwork_parses_once_the_body_has_a_colour() {
        // A token that is not a valid colour, or artwork that is not valid SVG, would draw nothing at
        // all — and a missing icon looks like a layout bug, not a parse bug.
        assert!(render(DEFAULT).is_some(), "the default colour renders");
        assert!(render("#8a5cf6").is_some());
    }

    #[test]
    fn the_body_of_the_artwork_is_the_token_and_nothing_else() {
        // A file whose body is a fixed colour is a file whose colour never changes, which would look
        // like a cache bug for an hour. Every use of the token has to be a fill, because a token in
        // a stroke would colour the outline and lose the shape.
        let shapes = strip_comments(MARK);
        let uses = shapes.matches(BODY).count();
        assert!(uses > 0, "the artwork carries the body token");
        assert_eq!(
            shapes.matches(&format!("fill=\"{BODY}\"")).count(),
            uses,
            "the body token is only ever a fill"
        );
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
