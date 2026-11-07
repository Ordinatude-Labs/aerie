//! The Aerie window, and the entry points that three platforms use to show it.
//!
//! One Slint source draws all five surfaces at any width, so the desktop binary, the Android
//! `cdylib`, and the iOS static library share it rather than each holding a copy (ADR 0030,
//! ADR 0031). The desktop binary calls [`run`]. Android calls [`android_main`], which the
//! `android-activity` crate looks up by name. iOS calls [`aerie_ios_main`] from its scene
//! delegate, which is the way winit enters a UIKit application.
//!
//! On a desktop the window starts its own hub, on loopback, with its own data directory, and then
//! reports what that hub says about itself (ADR 0030). A phone cannot host a hub, so a mobile
//! client reaches a hub on another machine through the address the person types into the window,
//! and nothing here starts one on Android or iOS.

slint::include_modules!();

#[cfg(not(any(target_os = "android", target_os = "ios")))]
mod hub;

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
    #[cfg(not(any(target_os = "android", target_os = "ios")))]
    start_own_hub(&window);
    window.run()
}

/// Starts the hub this desktop owns and paints what it reports.
///
/// The window is already open, because a person who double-clicks an icon should see a window and
/// not an empty screen while a store opens. The hub runs on a thread of its own with a runtime of
/// its own, so a slow first start cannot stall the window, and the status line is set from the
/// event loop once the answer exists.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn start_own_hub(window: &AppWindow) {
    let data_dir = hub::default_data_dir();
    let weak = window.as_weak();
    std::thread::spawn(move || {
        let status = match hub::start(&data_dir) {
            Ok(running) => {
                let owner = match block_on(hub::setup_state(&running.address)) {
                    Ok(state) if state.has_owner => "owner created",
                    Ok(_) => "no owner yet: this is the first run",
                    Err(_) => "the setup state could not be read",
                };
                format!(
                    "hub {} \u{b7} {} \u{b7} data {}",
                    running.address,
                    owner,
                    running.data_dir.display()
                )
            }
            Err(error) => format!("the embedded hub did not start: {error}"),
        };
        let _ = slint::invoke_from_event_loop(move || {
            if let Some(window) = weak.upgrade() {
                window.set_status_line(status.into());
            }
        });
    });
}

/// Runs one future to completion on a private runtime.
///
/// The UI thread is not a runtime, and the work here is one store read before the window is
/// updated: a runtime of its own keeps that out of the UI thread's way without a shared handle.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn block_on<F: std::future::Future>(future: F) -> F::Output {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("a runtime for one store read")
        .block_on(future)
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
