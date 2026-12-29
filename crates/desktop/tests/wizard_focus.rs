//! The first-run wizard traps focus, proved without a window or a display.
//!
//! UX-19: while the wizard is the only legal surface, Tab cycles through the controls inside the
//! card, the shell and the top bar's controls stay out of reach, and a click outside the card
//! cannot activate anything behind it.

#![cfg(not(any(target_os = "android", target_os = "ios")))]

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use slint::platform::{Key, PointerEventButton, WindowEvent};
use slint::{ComponentHandle as _, LogicalPosition, LogicalSize};

fn press(window: &aerie_desktop::AppWindow, text: impl Into<slint::SharedString>) {
    let text = text.into();
    window
        .window()
        .dispatch_event(WindowEvent::KeyPressed { text: text.clone() });
    window
        .window()
        .dispatch_event(WindowEvent::KeyReleased { text });
}

fn click(window: &aerie_desktop::AppWindow, x: f32, y: f32) {
    let position = LogicalPosition::new(x, y);
    window
        .window()
        .dispatch_event(WindowEvent::PointerMoved { position });
    window.window().dispatch_event(WindowEvent::PointerPressed {
        position,
        button: PointerEventButton::Left,
    });
    window
        .window()
        .dispatch_event(WindowEvent::PointerReleased {
            position,
            button: PointerEventButton::Left,
        });
}

#[test]
fn the_wizard_card_is_the_only_thing_tab_can_reach() {
    i_slint_backend_testing::init_integration_test_with_system_time();
    let window = aerie_desktop::AppWindow::new().expect("the window builds headlessly");
    window.window().dispatch_event(WindowEvent::Resized {
        size: LogicalSize::new(1180.0, 800.0),
    });
    window.set_wizard_open(true);
    window.set_wizard_step(0);

    // A click on the top-left menu area (or the dim background around the card) is blocked while
    // the wizard is open, even though the top bar is still drawn behind the card.
    let settings_toggled = Arc::new(AtomicBool::new(false));
    let sink = Arc::clone(&settings_toggled);
    window.on_settings_toggle(move || sink.store(true, Ordering::SeqCst));
    click(&window, 25.0, 24.0);
    click(&window, 80.0, 400.0);
    assert!(
        !settings_toggled.load(Ordering::SeqCst),
        "a click outside the wizard reached the menu"
    );

    // With no focus, the first Tab lands on the installation-name field inside the card. Typing
    // there changes the wizard's own answer, not a field in the hidden shell.
    window.set_setup_name("".into());
    press(&window, Key::Tab);
    press(&window, "z");
    assert_eq!(
        window.get_setup_name(),
        "z",
        "the first Tab focused the name field inside the card"
    );

    // Local setup follows the name. Toggle it both ways before continuing in guided mode.
    window.set_setup_owner("".into());
    press(&window, Key::Tab);
    press(&window, Key::Space);
    assert!(window.get_local_setup());
    assert_eq!(window.get_setup_owner(), "owner");
    press(&window, Key::Space);
    assert!(!window.get_local_setup());

    // The next Tab reaches Next, and Space activates it. Then Tab wraps back into the card
    // instead of stopping on the card's invisible focus scope or the hidden shell.
    let advanced = Arc::new(AtomicBool::new(false));
    let next_sink = Arc::clone(&advanced);
    window.on_setup_next(move || next_sink.store(true, Ordering::SeqCst));
    press(&window, Key::Tab);
    press(&window, Key::Space);
    assert!(
        advanced.load(Ordering::SeqCst),
        "Space on the focused Next button did not activate it"
    );
    press(&window, Key::Tab);
    window.set_setup_name("".into());
    press(&window, "y");
    assert_eq!(
        window.get_setup_name(),
        "y",
        "Tab wrapped from the last control back into the card"
    );

    // The option cards are controls too: on the profile step Tab reaches each one and Space
    // chooses it, so keyboard-only use can change the answer.
    window.set_wizard_step(2);
    window.set_setup_profile("solo".into());
    press(&window, Key::Tab);
    press(&window, Key::Tab);
    press(&window, Key::Space);
    assert_eq!(
        window.get_setup_profile(),
        "small_team",
        "Space chose the focused profile option"
    );

    // The owner step asks only for the account name. With no password entered, the step still
    // advances: the desktop first run is passwordless.
    window.set_wizard_step(1);
    window.set_setup_owner("".into());
    window.set_setup_password("".into());
    press(&window, Key::Tab);
    press(&window, "o");
    assert_eq!(
        window.get_setup_owner(),
        "o",
        "the owner step's first field is the account name"
    );
    assert_eq!(
        window.get_setup_password(),
        "",
        "the owner step never asks for or changes a password"
    );
    advanced.store(false, Ordering::SeqCst);
    for _ in 0..3 {
        press(&window, Key::Tab);
        press(&window, Key::Space);
        if advanced.load(Ordering::SeqCst) {
            break;
        }
    }
    assert!(
        advanced.load(Ordering::SeqCst),
        "the owner step advanced with only an account name"
    );
}
