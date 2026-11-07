// Aerie, as a native window.
//
// The window is the product: a person installs one program, opens it, and it starts its own hub on
// loopback with its own data directory. There is no service to start and no command to run (ADR
// 0030). The application reaches that hub through the same HTTP API a remote client uses, so the
// embedded hub is not a privileged back door.
//
// The layout is Aerie's seven surfaces — Chat, Files, Secrets, Settings, Status, Security, Teams —
// drawn in Slint, with no browser engine anywhere in the process. The window itself lives in the
// library, because Android and iOS show the same one (ADR 0031).

fn main() -> Result<(), slint::PlatformError> {
    aerie_desktop::init_logging();
    aerie_desktop::run()
}
