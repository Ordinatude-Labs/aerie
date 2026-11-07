// The whole iOS entry point. Configured, not executed: no host in this workspace has Xcode
// (ADR 0031).
//
// The Rust function must run before UIKit starts, because the window's event loop calls
// `UIApplicationMain` itself. A `@main` type with a `main()` is that place, and an
// `UIApplicationDelegate` is not: by the time a delegate method runs, `UIApplicationMain` is
// already on the stack and the event loop refuses to start.

import Foundation

@main
struct AerieApp {
    static func main() {
        aerie_ios_main()
    }
}
