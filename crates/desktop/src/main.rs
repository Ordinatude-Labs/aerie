// Aerie, as a native window.
//
// The window is the product: a person installs one program, opens it, and it starts its own hub on
// loopback with its own data directory. There is no service to start and no command to run (ADR
// 0030). The application reaches that hub through the same HTTP API a remote client uses, so the
// embedded hub is not a privileged back door.
//
// The layout is Aerie's five surfaces — Status, Chat, Security, Teams, Secrets — drawn in Slint,
// with no browser engine anywhere in the process.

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
    AppWindow::new()?.run()
}
