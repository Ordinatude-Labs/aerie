//! The desktop notification, and the tray icon, for the platforms that have a session bus.
//!
//! Both are best effort and neither is a control. A machine with no notification daemon — a
//! container, a bare X session, a machine where the person turned notifications off — is a normal
//! machine, and the window must open and work there. So a failure is logged at debug and nothing
//! else: there is no dialog, no retry, and no state that depends on the message having arrived.
//!
//! Only Linux is wired here. The protocol is the session bus's own, which is why this needs no GTK
//! and no system library at build time; a Windows or macOS tray is a different crate and a decision
//! this build has not taken (ADR 0030).

/// Sends one desktop notification, or says nothing when there is no daemon to receive it.
pub fn send(summary: &str, body: &str) {
    #[cfg(target_os = "linux")]
    {
        use notify_rust::Notification;
        if let Err(error) = Notification::new()
            .appname("Aerie")
            .summary(summary)
            .body(body)
            .show()
        {
            tracing::debug!(%error, "the desktop notification was not shown");
        }
    }
    // Another platform has no transport yet, and saying so on the console once is not worth a
    // warning per message.
    #[cfg(not(target_os = "linux"))]
    {
        let _ = (summary, body);
    }
}

/// Starts the tray icon, if this session has one, and returns whether it did.
///
/// The icon carries the installation's name and one action: quit. A tray that could show or hide
/// the window would need a handle on the window from another thread, and Slint does not expose one
/// on Linux; the honest thing is a menu with the action that does work.
///
/// The returned flag is false when there is no tray host — a bare X session or a container — which
/// is not an error and changes nothing about the window.
#[cfg(target_os = "linux")]
pub fn start(name: &str) -> bool {
    struct Icon {
        name: String,
    }

    impl ksni::Tray for Icon {
        fn id(&self) -> String {
            "aerie".to_owned()
        }

        fn title(&self) -> String {
            self.name.clone()
        }

        fn icon_name(&self) -> String {
            // The name the package installs the window's own mark under, so the tray and the launcher
            // are the same drawing. A session that has not installed the package has no such icon and
            // draws a placeholder, which is not an error.
            "aerie-desktop".to_owned()
        }

        fn menu(&self) -> Vec<ksni::MenuItem<Self>> {
            use ksni::menu::StandardItem;
            vec![
                StandardItem {
                    label: format!("{} is running", self.name),
                    enabled: false,
                    ..Default::default()
                }
                .into(),
                ksni::MenuItem::Separator,
                StandardItem {
                    label: "Quit Aerie".to_owned(),
                    activate: Box::new(|_| {
                        // The tray outlives the window's event loop only in the sense that it is on
                        // its own thread; ending the loop ends the process, which ends the icon.
                        let _ = slint::quit_event_loop();
                    }),
                    ..Default::default()
                }
                .into(),
            ]
        }
    }

    // Registration is asynchronous because it is a bus call, and its answer is the only thing that
    // says whether this session has a tray host. The service owns its own thread and its own
    // connection, and the answer is passed back so the caller can say what happened.
    use ksni::TrayMethods as _;

    let (report, answer) = std::sync::mpsc::channel();
    let name = name.to_owned();
    let spawned = std::thread::Builder::new()
        .name("aerie-tray".to_owned())
        .spawn(move || {
            let Ok(runtime) = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
            else {
                let _ = report.send(false);
                return;
            };
            runtime.block_on(async move {
                // `spawn` is a method on the tray itself, so the service is the receiver rather
                // than an argument.
                match (Icon { name }).spawn().await {
                    Ok(handle) => {
                        let _ = report.send(true);
                        // The handle owns the bus connection and the service's own task, so it has
                        // to stay alive; parking this thread is what keeps it registered without a
                        // timer. Closing the window ends the process, which ends the service.
                        let _handle = handle;
                        std::future::pending::<()>().await;
                    }
                    Err(error) => {
                        tracing::debug!(%error, "this session has no tray icon");
                        let _ = report.send(false);
                    }
                }
            });
        });
    if spawned.is_err() {
        return false;
    }
    // A thread that is still registering has answered nothing yet; waiting for it is what makes the
    // returned flag mean "registered" rather than "asked".
    answer
        .recv_timeout(std::time::Duration::from_secs(5))
        .unwrap_or(false)
}

/// A phone has no tray and no desktop notification service.
#[cfg(not(target_os = "linux"))]
pub fn start(_name: &str) -> bool {
    false
}
