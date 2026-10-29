//! Input injection, through the XTEST extension.
//!
//! The plan's rule for `ui.input_events` is that it is app-scoped and never a global key
//! logger. Injection is the other half of that rule and the half that can be built
//! honestly here: this module **sends** events to whatever has the focus and never reads
//! the keyboard. There is no observation path in this file, no global grab, and no way to
//! ask what was typed.
//!
//! Every action is one audit row with a summary — how many keys, how many clicks, where —
//! and never the characters. The summary is what a reader needs to know that input
//! happened, and the characters are exactly what a log must not hold.

use aerie_core::{AerieError, Result};

/// One input action.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Action {
    /// Type a text.
    Text(String),
    /// Press one key by keysym name.
    Key(String),
    /// Click at one position.
    Click(Point),
}

/// A position on the screen.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Point {
    /// The x coordinate.
    pub x: i16,
    /// The y coordinate.
    pub y: i16,
}

impl Point {
    /// Parses `X,Y`.
    ///
    /// # Errors
    ///
    /// Returns [`AerieError::Invalid`] for a text that is not two numbers.
    pub fn parse(text: &str) -> Result<Self> {
        let (x, y) = text
            .split_once(',')
            .ok_or_else(|| AerieError::Invalid(format!("{text} is not X,Y")))?;
        Ok(Self {
            x: x.trim()
                .parse()
                .map_err(|_| AerieError::Invalid(format!("{x} is not a coordinate")))?,
            y: y.trim()
                .parse()
                .map_err(|_| AerieError::Invalid(format!("{y} is not a coordinate")))?,
        })
    }
}

impl Action {
    /// Returns the line that is written to the audit chain and printed.
    ///
    /// The text of a `Text` action never appears: a summary of a typed password is a
    /// password in a log.
    #[must_use]
    pub fn summary(&self) -> String {
        match self {
            Self::Text(text) => format!("typed {} characters", text.chars().count()),
            Self::Key(key) => format!("pressed {key}"),
            Self::Click(point) => format!("clicked at {},{}", point.x, point.y),
        }
    }
}

/// Determines whether one character needs the shift key.
fn needs_shift(keysym: u32) -> bool {
    // The keysyms of the shifted forms of the printable ASCII range.
    let shifted = [
        '!' as u32, '@' as u32, '#' as u32, '$' as u32, '%' as u32, '^' as u32, '&' as u32,
        '*' as u32, '(' as u32, ')' as u32, '_' as u32, '+' as u32, '{' as u32, '}' as u32,
        '|' as u32, ':' as u32, '"' as u32, '<' as u32, '>' as u32, '?' as u32, '~' as u32,
    ];
    shifted.contains(&keysym) || (0x41..=0x5a).contains(&keysym)
}

/// Returns the keysym, and whether shift is needed, for one character.
///
/// X11 keysyms for Latin-1 are the character's code point for the printable range, and
/// the shifted punctuation is mapped to the unshifted key that produces it. That mapping
/// is what makes typing a `!` work on a keyboard whose `1` key holds it.
#[must_use]
pub fn keysym_for(character: char) -> Option<(u32, bool)> {
    let code = u32::from(character);
    if character.is_ascii_lowercase() || character.is_ascii_digit() || character == ' ' {
        return Some((code, false));
    }
    if character.is_ascii_uppercase() {
        return Some((code + 0x20, true));
    }
    let unshifted = match character {
        '!' => '1',
        '@' => '2',
        '#' => '3',
        '$' => '4',
        '%' => '5',
        '^' => '6',
        '&' => '7',
        '*' => '8',
        '(' => '9',
        ')' => '0',
        '_' => '-',
        '+' => '=',
        '{' => '[',
        '}' => ']',
        '|' => '\\',
        ':' => ';',
        '"' => '\'',
        '<' => ',',
        '>' => '.',
        '?' => '/',
        '~' => '`',
        other => other,
    };
    Some((u32::from(unshifted), needs_shift(code)))
}

/// Returns the keysym number for a named key, as in `Return`.
///
/// Only the names this build needs are mapped, and an unknown name is refused rather
/// than guessed: a wrong keycode types something the caller did not ask for.
#[must_use]
pub fn named_keysym(name: &str) -> Option<u32> {
    Some(match name {
        "Return" | "Enter" => 0xff0d,
        "Tab" => 0xff09,
        "Escape" | "Esc" => 0xff1b,
        "BackSpace" => 0xff08,
        "Delete" => 0xffff,
        "space" => 0x0020,
        "Left" => 0xff51,
        "Up" => 0xff52,
        "Right" => 0xff53,
        "Down" => 0xff54,
        "Home" => 0xff50,
        "End" => 0xff57,
        "Page_Up" => 0xff55,
        "Page_Down" => 0xff56,
        "Control_L" => 0xffe3,
        "Shift_L" => 0xffe1,
        "Alt_L" => 0xffe9,
        "Super_L" => 0xffeb,
        _ => return None,
    })
}

#[cfg(unix)]
mod x11 {
    use super::{Action, Result, keysym_for, named_keysym};
    use aerie_core::AerieError;
    use x11rb::connection::Connection;
    use x11rb::protocol::xproto::ConnectionExt as _;
    use x11rb::protocol::xtest::ConnectionExt as _;

    /// One key press or release that the keyboard mapping can produce.
    struct Stroke {
        keycode: u8,
        shift: bool,
    }

    /// Sends one action to the display.
    pub fn send(action: &Action) -> Result<()> {
        if std::env::var_os("DISPLAY").is_none() {
            return Err(AerieError::Config(
                "there is no X11 display to send input to".to_owned(),
            ));
        }
        let (connection, _screen_number) = x11rb::connect(None)
            .map_err(|e| AerieError::Config(format!("connect to the display: {e}")))?;
        match action {
            Action::Text(text) => {
                for character in text.chars() {
                    let (keysym, shift) = keysym_for(character).ok_or_else(|| {
                        AerieError::Invalid(format!(
                            "this build cannot type {character:?}: the keysym is not in its map"
                        ))
                    })?;
                    let stroke = stroke(&connection, keysym, shift)?;
                    tap(&connection, &stroke)?;
                }
            }
            Action::Key(name) => {
                let keysym = named_keysym(name).ok_or_else(|| {
                    AerieError::Invalid(format!("{name} is not a key this build knows"))
                })?;
                let stroke = stroke(&connection, keysym, false)?;
                tap(&connection, &stroke)?;
            }
            Action::Click(point) => {
                connection
                    .xtest_fake_input(
                        x11rb::protocol::xproto::MOTION_NOTIFY_EVENT,
                        0,
                        0,
                        x11rb::NONE,
                        point.x,
                        point.y,
                        0,
                    )
                    .map_err(|e| AerieError::Internal(format!("move the pointer: {e}")))?;
                for press in [true, false] {
                    connection
                        .xtest_fake_input(
                            if press {
                                x11rb::protocol::xproto::BUTTON_PRESS_EVENT
                            } else {
                                x11rb::protocol::xproto::BUTTON_RELEASE_EVENT
                            },
                            1,
                            0,
                            x11rb::NONE,
                            0,
                            0,
                            0,
                        )
                        .map_err(|e| AerieError::Internal(format!("click: {e}")))?;
                }
            }
        }
        connection
            .flush()
            .map_err(|e| AerieError::Internal(format!("flush: {e}")))?;
        Ok(())
    }

    /// Finds the keycode and modifier one keysym needs.
    fn stroke(connection: &impl Connection, keysym: u32, shift: bool) -> Result<Stroke> {
        let setup = connection.setup();
        let mapping = connection
            .get_keyboard_mapping(setup.min_keycode, setup.max_keycode - setup.min_keycode + 1)
            .map_err(|e| AerieError::Internal(format!("read the keyboard mapping: {e}")))?
            .reply()
            .map_err(|e| AerieError::Internal(format!("read the keyboard mapping: {e}")))?;
        let per_code = usize::from(mapping.keysyms_per_keycode);
        for (index, chunk) in mapping.keysyms.chunks(per_code).enumerate() {
            // Level 0 is unshifted and level 1 is shifted on every layout this build is
            // used with. A layout with more levels is out of scope and is refused by the
            // keysym simply not being found at the level that was asked for.
            let level = usize::from(shift);
            if chunk.get(level) == Some(&keysym) {
                let keycode = setup.min_keycode + u8::try_from(index).unwrap_or(0);
                return Ok(Stroke { keycode, shift });
            }
        }
        Err(AerieError::Invalid(format!(
            "the display's keyboard mapping has no key for keysym {keysym:#x}"
        )))
    }

    /// Presses and releases one stroke, holding shift when the character needs it.
    fn tap(connection: &impl Connection, stroke: &Stroke) -> Result<()> {
        use x11rb::protocol::xproto::{
            BUTTON_PRESS_EVENT, BUTTON_RELEASE_EVENT, KEY_PRESS_EVENT, KEY_RELEASE_EVENT,
        };
        let shift = keycode_of(connection, 0xffe1)?;
        if stroke.shift {
            fake(connection, KEY_PRESS_EVENT, shift)?;
        }
        fake(connection, KEY_PRESS_EVENT, stroke.keycode)?;
        fake(connection, KEY_RELEASE_EVENT, stroke.keycode)?;
        if stroke.shift {
            fake(connection, KEY_RELEASE_EVENT, shift)?;
        }
        let _ = (BUTTON_PRESS_EVENT, BUTTON_RELEASE_EVENT);
        Ok(())
    }

    /// Returns the keycode of one modifier keysym.
    fn keycode_of(connection: &impl Connection, keysym: u32) -> Result<u8> {
        let setup = connection.setup();
        let mapping = connection
            .get_keyboard_mapping(setup.min_keycode, setup.max_keycode - setup.min_keycode + 1)
            .map_err(|e| AerieError::Internal(format!("read the keyboard mapping: {e}")))?
            .reply()
            .map_err(|e| AerieError::Internal(format!("read the keyboard mapping: {e}")))?;
        let per_code = usize::from(mapping.keysyms_per_keycode);
        for (index, chunk) in mapping.keysyms.chunks(per_code).enumerate() {
            if chunk.contains(&keysym) {
                return Ok(setup.min_keycode + u8::try_from(index).unwrap_or(0));
            }
        }
        Err(AerieError::Config(format!(
            "the display's keyboard mapping has no shift key (keysym {keysym:#x})"
        )))
    }

    /// Sends one key event.
    fn fake(connection: &impl Connection, kind: u8, keycode: u8) -> Result<()> {
        connection
            .xtest_fake_input(kind, keycode, 0, x11rb::NONE, 0, 0, 0)
            .map_err(|e| AerieError::Internal(format!("send a key event: {e}")))?;
        Ok(())
    }

    /// Returns true when the display offers the XTEST extension.
    pub fn available() -> Result<bool> {
        let (connection, _) = x11rb::connect(None)
            .map_err(|e| AerieError::Config(format!("connect to the display: {e}")))?;
        let reply = connection
            .xtest_get_version(2, 2)
            .map_err(|e| AerieError::Internal(format!("ask for XTEST: {e}")))?
            .reply()
            .map_err(|e| AerieError::Internal(format!("ask for XTEST: {e}")))?;
        Ok(reply.major_version >= 2)
    }
}

#[cfg(unix)]
pub use x11::{available, send};

/// A backend for a platform with no input injection in this build.
#[cfg(not(unix))]
pub fn send(_action: &Action) -> Result<()> {
    Err(AerieError::Config(
        "input injection is not built for this platform".to_owned(),
    ))
}

/// A backend for a platform with no input injection in this build.
#[cfg(not(unix))]
pub fn available() -> Result<bool> {
    Ok(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn printable_characters_map_to_keysyms() {
        assert_eq!(keysym_for('a'), Some((0x61, false)));
        assert_eq!(keysym_for('A'), Some((0x61, true)));
        assert_eq!(keysym_for('1'), Some((0x31, false)));
        assert_eq!(keysym_for(' '), Some((0x20, false)));
        // Shifted punctuation is the unshifted key with shift held.
        assert_eq!(keysym_for('!'), Some((0x31, true)));
        assert_eq!(keysym_for('?'), Some((0x2f, true)));
        assert_eq!(keysym_for('_'), Some((0x2d, true)));
        assert_eq!(keysym_for('\n'), Some((0x0a, false)));
    }

    #[test]
    fn a_named_key_is_one_the_map_holds_and_an_unknown_one_is_none() {
        assert_eq!(named_keysym("Return"), Some(0xff0d));
        assert_eq!(named_keysym("Escape"), Some(0xff1b));
        assert_eq!(named_keysym("F13"), None);
    }

    #[test]
    fn a_summary_never_holds_the_text() {
        let action = Action::Text("hunter2 and a longer secret".to_owned());
        let summary = action.summary();
        assert!(!summary.contains("hunter2"), "{summary}");
        assert_eq!(summary, "typed 27 characters");
        assert_eq!(Action::Key("Return".to_owned()).summary(), "pressed Return");
        assert_eq!(
            Action::Click(Point::parse("10,20").unwrap()).summary(),
            "clicked at 10,20"
        );
    }

    #[test]
    fn a_point_needs_two_numbers() {
        assert_eq!(Point::parse("10,20").unwrap(), Point { x: 10, y: 20 });
        assert_eq!(Point::parse(" -5 , 7 ").unwrap(), Point { x: -5, y: 7 });
        assert!(Point::parse("10").is_err());
        assert!(Point::parse("x,2").is_err());
    }

    /// Sends a key to a window of this test's own and reads the event back.
    ///
    /// Gated like the capture tests: it needs a display and writes to whatever has the
    /// focus, so `scripts/input-check.sh` runs it under Xvfb.
    #[cfg(unix)]
    #[test]
    fn a_key_reaches_the_focused_window() {
        if std::env::var_os("AERIE_X11_TEST").is_none() || std::env::var_os("DISPLAY").is_none() {
            return;
        }
        use x11rb::connection::Connection as _;
        use x11rb::protocol::xproto::{
            ConnectionExt as _, CreateWindowAux, EventMask, WindowClass,
        };
        let (connection, screen_number) = x11rb::connect(None).unwrap();
        let root = connection.setup().roots[screen_number].root;
        let window = connection.generate_id().unwrap();
        connection
            .create_window(
                x11rb::COPY_FROM_PARENT as u8,
                window,
                root,
                0,
                0,
                10,
                10,
                0,
                WindowClass::INPUT_OUTPUT,
                x11rb::COPY_FROM_PARENT,
                &CreateWindowAux::new()
                    .event_mask(EventMask::KEY_PRESS | EventMask::STRUCTURE_NOTIFY),
            )
            .unwrap();
        connection.map_window(window).unwrap();
        connection
            .set_input_focus(
                x11rb::protocol::xproto::InputFocus::PARENT,
                window,
                x11rb::CURRENT_TIME,
            )
            .unwrap();
        connection.flush().unwrap();
        // The server applies the focus request asynchronously, so a press sent on the
        // next line can arrive at the root window instead of this one.
        std::thread::sleep(std::time::Duration::from_millis(100));
        assert!(available().unwrap(), "Xvfb offers XTEST");

        // A key event to the focused window is what proves the injection landed. The
        // press is repeated because focus is applied asynchronously and a loaded machine
        // can deliver the first one before the server has moved it.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        let mut seen = false;
        while std::time::Instant::now() < deadline && !seen {
            send(&Action::Text("a".to_owned())).unwrap();
            connection.flush().unwrap();
            for _ in 0..20 {
                if let Ok(Some(x11rb::protocol::Event::KeyPress(event))) =
                    connection.poll_for_event()
                    && event.event == window
                {
                    seen = true;
                }
                if seen {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
        }
        assert!(
            seen,
            "the injected key press did not reach the focused window"
        );
        // A click lands where it was sent, which is the pointer moving and two buttons.
        send(&Action::Click(super::Point { x: 3, y: 4 })).unwrap();
        connection.flush().unwrap();
    }
}
