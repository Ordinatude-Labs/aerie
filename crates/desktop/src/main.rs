// Aerie, as a native window.
//
// The window is the product: a person installs one program, opens it, and it starts its own hub on
// loopback with its own data directory. There is no service to start and no command to run (ADR
// 0030). The application reaches that hub through the same HTTP API a remote client uses, so the
// embedded hub is not a privileged back door.
//
// The layout is Aerie's five surfaces — Status, Chat, Security, Teams, Secrets — drawn in Slint,
// with no browser engine anywhere in the process.

mod hub;

// `include_modules!` is what slint-build generates: the Rust type for the component in
// `ui/app.slint`, named after it.
slint::include_modules!();

fn main() -> Result<(), slint::PlatformError> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .init();

    let data_dir = hub::default_data_dir();
    // The window opens first and then fills in, because a person who double-clicks an icon should
    // see a window rather than nothing while a store opens.
    let window = AppWindow::new()?;
    let weak = window.as_weak();
    let dir = data_dir.clone();
    std::thread::spawn(move || {
        let status = match hub::start(&dir) {
            Ok(running) => {
                let owner = match block_on(hub::setup_state(&running.address)) {
                    Ok(state) if state.has_owner => "owner created",
                    Ok(_) => "no owner yet: this is the first run",
                    Err(_) => "the setup state could not be read",
                };
                format!(
                    "hub {} · {} · data {}",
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
    window.run()
}

/// Runs one future to completion on a private runtime.
///
/// The UI thread is not a runtime, and the work here is one store read before the window is
/// updated: a runtime of its own keeps that out of the UI thread's way without a shared handle.
fn block_on<F: std::future::Future>(future: F) -> F::Output {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("a runtime for one store read")
        .block_on(future)
}
