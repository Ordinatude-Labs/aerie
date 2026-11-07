//! The Aerie window, and the entry points that three platforms use to show it.
//!
//! One Slint source draws all five surfaces at any width, so the desktop binary, the Android
//! `cdylib`, and the iOS static library share it rather than each holding a copy (ADR 0030,
//! ADR 0031). The desktop binary calls [`run`]. Android calls [`android_main`], which the
//! `android-activity` crate looks up by name. iOS calls [`aerie_ios_main`] from its scene
//! delegate, which is the way winit enters a UIKit application.
//!
//! Nothing here starts a hub. A phone cannot host one, so a mobile client reaches a hub on
//! another machine through the address the person types into the window.

slint::include_modules!();

/// The size of the desktop window.
const DESKTOP_SIZE: (f32, f32) = (1180.0, 800.0);

/// The size of the phone preview, which is a common phone in portrait.
const PHONE_PREVIEW_SIZE: (f32, f32) = (400.0, 840.0);

/// Starts logging at `RUST_LOG`, or at `info` when that variable is absent.
pub fn init_logging() {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .init();
}

/// Chooses the window size for this run.
///
/// The layout picks its shape from the window width, so a 400-pixel window is the test for the
/// phone layout. A phone gives the window its own size, so this returns nothing there and the
/// size in the declaration stays as the first approximation until the surface reports the real
/// one. The size has to be set before the window is shown, because Slint only keeps an explicit
/// size when the window is created with it.
pub fn window_size() -> Option<(f32, f32)> {
    if std::env::var("AERIE_UI_PREVIEW").as_deref() == Ok("phone") {
        Some(PHONE_PREVIEW_SIZE)
    } else if cfg!(any(target_os = "android", target_os = "ios")) {
        None
    } else {
        Some(DESKTOP_SIZE)
    }
}

/// Creates the window and runs it until the person closes it.
pub fn run() -> Result<(), slint::PlatformError> {
    let window = AppWindow::new()?;
    if let Some((width, height)) = window_size() {
        window.set_window_width(width);
        window.set_window_height(height);
        window
            .window()
            .set_size(slint::WindowSize::Logical(slint::LogicalSize::new(
                width, height,
            )));
    }
    window.run()
}

/// The Android entry point, called by `android-activity` on its own thread.
#[cfg(target_os = "android")]
#[unsafe(no_mangle)]
pub fn android_main(app: slint::android::AndroidApp) {
    init_logging();
    if let Err(error) = slint::android::init(app) {
        eprintln!("aerie: the Android backend did not start: {error}");
        return;
    }
    if let Err(error) = run() {
        eprintln!("aerie: the window ended with an error: {error}");
    }
}

/// The iOS entry point, called from the Swift application delegate.
#[cfg(target_os = "ios")]
#[unsafe(no_mangle)]
pub extern "C" fn aerie_ios_main() {
    init_logging();
    if let Err(error) = run() {
        eprintln!("aerie: the window ended with an error: {error}");
    }
}
