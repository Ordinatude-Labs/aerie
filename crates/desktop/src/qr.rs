// A join code as a QR a phone's camera can read.
//
// The joining device needs the code itself, and the phone app cannot scan a QR to join a network — it
// *generates* one for its own login. So what this draws is the code as text in a square, which a
// camera's Live Text or Lens can select and copy, and which a person can retype if their camera will
// not. That is why the same value is shown as selectable text beside it: the QR is a convenience and
// never the only way to get the value across.
//
// The matrix is produced here and handed to Slint as pixels, so there is no image crate, no temporary
// file, and nothing to clean up. A value too long for a QR is a refusal with the reason, not a blank
// square: a code that silently fails to render is a code somebody types wrong.

use aerie_core::Result;

/// A QR as an image Slint can draw, with the module count so the caller can size it to whole pixels.
#[derive(Debug)]
pub struct Rendered {
    /// The pixels, one per module, scaled by [`Rendered::scale`].
    pub image: slint::Image,
    /// How many pixels each module became, so the drawing is sharp at any window size.
    pub scale: u32,
}

/// Renders one value as a QR image.
///
/// `quiet` is the margin in modules. Four is the specification's minimum and what a camera expects;
/// a smaller margin is a code that only scans on a white background at the right distance.
///
/// # Errors
///
/// Returns [`aerie_core::AerieError::Invalid`] when the value does not fit a QR at this error
/// correction level, naming its length, because that is the one thing a person can act on.
pub fn render(value: &str, scale: u32) -> Result<Rendered> {
    use qrcode::QrCode;
    let code = QrCode::new(value.as_bytes()).map_err(|e| {
        aerie_core::AerieError::Invalid(format!(
            "this code is too long to draw as a QR ({} characters): {e}",
            value.chars().count()
        ))
    })?;
    let scale = scale.max(1);
    let width = code.width();
    let quiet = 4_usize;
    let side = u32::try_from(width + quiet * 2)
        .map_err(|_| aerie_core::AerieError::Internal("the QR is too wide".to_owned()))?
        * scale;
    let mut buffer = slint::SharedPixelBuffer::<slint::Rgba8Pixel>::new(side, side);
    let pixels = buffer.make_mut_bytes();
    // Everything is white first, then the dark modules are written: a QR is dark-on-light and a
    // transparent background is a code that scans on one screen and not on another.
    for byte in pixels.iter_mut() {
        *byte = 0xff;
    }
    let colours = code.to_colors();
    for (index, colour) in colours.iter().enumerate() {
        if *colour != qrcode::Color::Dark {
            continue;
        }
        let x = index % width;
        let y = index / width;
        for dy in 0..scale {
            for dx in 0..scale {
                let px = (u32::try_from(x + quiet).unwrap_or(0)) * scale + dx;
                let py = (u32::try_from(y + quiet).unwrap_or(0)) * scale + dy;
                let at = ((py * side + px) * 4) as usize;
                if at + 3 < pixels.len() {
                    pixels[at] = 0x15;
                    pixels[at + 1] = 0x18;
                    pixels[at + 2] = 0x1d;
                    pixels[at + 3] = 0xff;
                }
            }
        }
    }
    Ok(Rendered {
        image: slint::Image::from_rgba8(buffer),
        scale,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_join_code_is_drawn_at_the_size_its_modules_need() {
        let rendered = render("tskey-auth-k1234CNTRL-abcdefghijklmnop", 4).expect("a key fits");
        let side = rendered.image.size().width;
        assert_eq!(rendered.scale, 4);
        assert!(rendered.image.size().height == side, "a QR is square");
        // A whole number of modules plus the eight-module quiet zone, at four pixels each, so every
        // module lands on whole pixels and the code stays sharp.
        assert_eq!(side % 4, 0, "the image is not a whole number of modules");
        let modules = side / 4;
        assert!(
            modules > 8,
            "the quiet zone is part of the image: {modules}"
        );
        // A QR's width is 21 + 4n, which is 1 modulo 4, and the quiet zone is the 8 around it.
        assert_eq!((modules - 8) % 4, 1, "a QR version's width is 21 + 4n");
    }

    #[test]
    fn a_value_that_does_not_fit_is_refused_with_its_length() {
        let huge = "x".repeat(10_000);
        let refused = render(&huge, 4).unwrap_err();
        assert!(refused.message().contains("10000"), "{}", refused.message());
        assert!(refused.message().contains("QR"), "{}", refused.message());
    }

    #[test]
    fn a_scale_of_zero_is_one_rather_than_a_blank_image() {
        let rendered = render("tskey-auth-test", 0).expect("a key fits");
        assert_eq!(rendered.scale, 1);
        assert!(rendered.image.size().width >= 21);
    }
}
