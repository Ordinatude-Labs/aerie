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
pub mod hub;
#[cfg(not(any(target_os = "android", target_os = "ios")))]
pub mod notify;
#[cfg(not(any(target_os = "android", target_os = "ios")))]
pub mod surfaces;
#[cfg(not(any(target_os = "android", target_os = "ios")))]
pub mod watch;

#[cfg(not(any(target_os = "android", target_os = "ios")))]
use std::path::Path;
#[cfg(not(any(target_os = "android", target_os = "ios")))]
use std::sync::{Arc, Mutex};

/// What the hub this window started has told the window about itself.
///
/// The address is set as soon as the hub binds; the key method only after the store is open, which
/// is a moment later. Both are shared because both are read from whichever thread needs them
/// (ADR 0033).
#[cfg(not(any(target_os = "android", target_os = "ios")))]
#[derive(Clone, Debug, Default)]
struct Embedded {
    /// The loopback address the hub answers on, or empty before it binds.
    address: String,
    /// Where the master key lives: `file`, `platform store`, or `none`.
    ///
    /// This is the hub's own slot, shared rather than copied: the hub sets it once its store is
    /// open, which is after this struct is first filled, and a copy would freeze the first answer
    /// (ADR 0033).
    key_method: Arc<Mutex<&'static str>>,
}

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
    {
        let data_dir = hub::default_data_dir();
        // One slot for what the hub this process started has said about itself. The address is
        // empty until the hub binds, so the form reads it when a person submits rather than when
        // the window opens, and the key method follows a moment later.
        let address = Arc::new(Mutex::new(Embedded::default()));
        start_own_hub(&window, &data_dir, &address);
        wire_setup(&window, &data_dir, &address);
        wire_chat(&window, &address);
        wire_surfaces(&window, &address);
        // The name is the one the hub stores, so the tray and the title cannot disagree.
        //
        // A session with no tray host is a normal session, so the answer is logged and nothing
        // depends on it.
        if !notify::start(&window.get_app_name()) {
            tracing::debug!("this session has no tray icon");
        }
        wire_watch(&address);
    }
    window.run()
}

/// Starts the hub this desktop owns, then paints what it reports.
///
/// The window is already open, because a person who double-clicks an icon should see a window and
/// not an empty screen while a store opens. The hub runs on a thread of its own with a runtime of
/// its own, so a slow first start cannot stall the window, and every property is set from the event
/// loop once the answer exists.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn start_own_hub(window: &AppWindow, data_dir: &Path, address: &Arc<Mutex<Embedded>>) {
    let weak = window.as_weak();
    let dir = data_dir.to_path_buf();
    let address = Arc::clone(address);
    std::thread::spawn(move || {
        let started = hub::start(&dir);
        let _ = slint::invoke_from_event_loop(move || {
            let Some(window) = weak.upgrade() else {
                return;
            };
            match started {
                Ok(running) => {
                    {
                        let mut embedded = address.lock().expect("the address lock");
                        embedded.address = running.address.clone();
                        embedded.key_method = Arc::clone(&running.key_method);
                    }
                    refresh(&window, &address, &running.data_dir);
                }
                Err(error) => {
                    window
                        .set_status_line(format!("the embedded hub did not start: {error}").into());
                }
            }
        });
    });
}

/// Connects the first-run form and the rename control to the hub.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn wire_setup(window: &AppWindow, data_dir: &Path, slot: &Arc<Mutex<Embedded>>) {
    let first_run = Arc::clone(slot);
    let renamer = Arc::clone(slot);
    window.on_finish_setup({
        let weak = window.as_weak();
        let dir = data_dir.to_path_buf();
        move |name, owner, password, base_url, api_key, models| {
            let form = hub::SetupForm {
                name: name.to_string(),
                owner: owner.to_string(),
                password: password.to_string(),
                base_url: base_url.to_string(),
                api_key: api_key.to_string(),
                models: models.to_string(),
            };
            let weak = weak.clone();
            let dir = dir.clone();
            let slot = Arc::clone(&first_run);
            std::thread::spawn(move || {
                let outcome = block_on(async {
                    let address = slot.lock().expect("the address lock").address.clone();
                    let token = hub::first_run_token(&dir, "the application").await?;
                    hub::complete_setup(&address, &token, &form).await
                });
                let message = match outcome {
                    Ok(()) => "Setup finished.".to_owned(),
                    Err(error) => error.message().to_owned(),
                };
                let _ = slint::invoke_from_event_loop(move || {
                    if let Some(window) = weak.upgrade() {
                        window.set_setup_message(message.into());
                        refresh(&window, &slot, &dir);
                    }
                });
            });
        }
    });

    window.on_discover({
        let weak = window.as_weak();
        move |base_url, api_key| {
            let weak = weak.clone();
            std::thread::spawn(move || {
                let answer = block_on(hub::discover_models(base_url.as_str(), api_key.as_str()));
                let _ = slint::invoke_from_event_loop(move || {
                    let Some(window) = weak.upgrade() else {
                        return;
                    };
                    match answer {
                        Ok(models) => {
                            window.set_form_models(models.join(", ").into());
                            window.set_setup_message(
                                format!("{} models found.", models.len()).into(),
                            );
                        }
                        Err(error) => window.set_setup_message(error.message().into()),
                    }
                });
            });
        }
    });

    window.on_rename({
        let weak = window.as_weak();
        let dir = data_dir.to_path_buf();
        let slot = renamer;
        move |name| {
            let address = slot.lock().expect("the address lock").address.clone();
            let outcome = block_on(hub::rename(&address, name.as_str()));
            if let Some(window) = weak.upgrade() {
                match outcome {
                    Ok(stored) => window.set_setup_message(format!("Now called {stored}.").into()),
                    Err(error) => window.set_setup_message(error.message().into()),
                }
                refresh(&window, &slot, &dir);
            }
        }
    });
}

/// Re-reads the setup route and paints what the hub now says.
///
/// The name comes from the hub and not from the field, so a refusal leaves the old name on screen
/// and a rename that was trimmed shows what was stored.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn refresh(window: &AppWindow, slot: &Arc<Mutex<Embedded>>, data_dir: &Path) {
    let address = slot.lock().expect("the address lock").address.clone();
    let address = address.as_str();
    match block_on(hub::setup_state(address)) {
        Ok(status) => {
            window.set_app_name(status.name.clone().into());
            window.set_form_name(status.name.into());
            window.set_needs_setup(status.needs_setup);
            // The key's method is part of the line, not a separate panel: it is the one fact that
            // explains why a data directory copied to another machine refuses (ADR 0033).
            // Read after the hub answered, not before: the method is set once the store is open,
            // which is a moment after the address (ADR 0033).
            let key_method = *slot
                .lock()
                .expect("the address lock")
                .key_method
                .lock()
                .expect("the key method slot");
            let key = key_method;
            window.set_key_method(key.into());
            window.set_status_line(
                format!(
                    "hub {address} · {} · key: {key} · {}",
                    if status.has_owner {
                        "owner created"
                    } else {
                        "no owner yet: this is the first run"
                    },
                    data_dir.display()
                )
                .into(),
            );
        }
        Err(error) => {
            window.set_status_line(format!("the hub did not answer: {error}").into());
        }
    }
}

/// Connects the chat surface to the hub this window started.
///
/// The conversation is kept here, in memory, and the whole of it goes with each prompt so a
/// follow-up keeps its context. The send runs on a thread of its own, because a model reply takes
/// seconds and the window has to stay open and busy while it arrives. No key is sent: the hub
/// answers a loopback peer as the owner (ADR 0032).
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn wire_chat(window: &AppWindow, slot: &Arc<Mutex<Embedded>>) {
    let history = Arc::new(Mutex::new(Vec::<hub::ChatMessage>::new()));
    window.on_chat_send({
        let weak = window.as_weak();
        let slot = Arc::clone(slot);
        let history = Arc::clone(&history);
        move |prompt| {
            let text = prompt.trim().to_owned();
            if text.is_empty() {
                return;
            }
            let Some(window) = weak.upgrade() else {
                return;
            };
            if window.get_chat_busy() {
                return;
            }
            history
                .lock()
                .expect("the conversation lock")
                .push(hub::ChatMessage {
                    role: "user",
                    content: text.clone(),
                });
            window.set_chat_prompt(slint::SharedString::default());
            window.set_chat_message(slint::SharedString::default());
            window.set_chat_busy(true);
            paint_chat(&window, &history);

            let address = slot.lock().expect("the address lock").address.clone();
            let weak = weak.clone();
            let history = Arc::clone(&history);
            std::thread::spawn(move || {
                let messages = history.lock().expect("the conversation lock").clone();
                let outcome = block_on(hub::chat(&address, &messages));
                let _ = slint::invoke_from_event_loop(move || {
                    let Some(window) = weak.upgrade() else {
                        return;
                    };
                    {
                        let mut history = history.lock().expect("the conversation lock");
                        match &outcome {
                            // The reply is part of the conversation, so the next prompt sends what
                            // the provider just said as well as what the person did.
                            Ok(reply) => history.push(hub::ChatMessage {
                                role: "assistant",
                                content: reply.clone(),
                            }),
                            // A refusal is not a turn: the question stays in the transcript, and
                            // the reply is dropped so the conversation is not advanced by an error.
                            Err(_) => {
                                history.pop();
                            }
                        }
                    }
                    window.set_chat_busy(false);
                    if let Err(error) = &outcome {
                        window.set_chat_message(error.message().into());
                        window.set_chat_prompt(text.into());
                    }
                    paint_chat(&window, &history);
                });
            });
        }
    });
}

/// Draws the conversation as it stands.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn paint_chat(window: &AppWindow, history: &Arc<Mutex<Vec<hub::ChatMessage>>>) {
    let rows: Vec<ChatRow> = history
        .lock()
        .expect("the conversation lock")
        .iter()
        .map(|message| {
            let mine = message.role == "user";
            ChatRow {
                role: if mine { "You" } else { "Aerie" }.into(),
                text: message.content.clone().into(),
                mine,
            }
        })
        .collect();
    window.set_chat_rows(slint::ModelRc::new(slint::VecModel::from(rows)));
}

/// Connects the three read-only surfaces to the hub.
///
/// A surface is read when it is chosen, not when the window opens: a person who never opens Secrets
/// costs one read fewer, and the answer is as fresh as the click. The reads run on a thread of their
/// own for the same reason the chat does.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn wire_surfaces(window: &AppWindow, slot: &Arc<Mutex<Embedded>>) {
    window.on_page_chosen({
        let weak = window.as_weak();
        let slot = Arc::clone(slot);
        move |page| {
            // Status and Chat have their own state and their own wiring; only the three reads are
            // asked for here.
            if !(2..=4).contains(&page) {
                return;
            }
            let address = slot.lock().expect("the address lock").address.clone();
            if address.is_empty() {
                return;
            }
            let weak = weak.clone();
            std::thread::spawn(move || {
                let outcome = block_on(async {
                    let rows = match page {
                        2 => {
                            let status = hub::window_view(&address, "status").await?;
                            let approvals = hub::window_view(&address, "approvals").await?;
                            let persist = hub::window_view(&address, "persist").await?;
                            surfaces::security(&status, &approvals, &persist)
                        }
                        3 => {
                            let answer = hub::window_view(&address, "teams").await?;
                            surfaces::teams(&answer)
                        }
                        _ => {
                            let answer = hub::window_view(&address, "secrets").await?;
                            surfaces::secrets(&answer)
                        }
                    };
                    Ok::<_, aerie_core::AerieError>(rows)
                });
                let _ = slint::invoke_from_event_loop(move || {
                    let Some(window) = weak.upgrade() else {
                        return;
                    };
                    match outcome {
                        Ok(rows) => paint_surface(&window, page, &rows, ""),
                        Err(error) => paint_surface(&window, page, &[], error.message()),
                    }
                });
            });
        }
    });
}

/// Watches the two things a person has to be told about, and says so.
///
/// The window is not the only thing happening: a machine can wait for a secret, and a second hub
/// can take the lease, while nobody is looking at this screen. One thread polls both answers on a
/// timer and notifies on a change, which is the sentence the window cannot draw for somebody who is
/// not there.
///
/// The first pass only records what it saw, so opening the window does not announce a fleet that
/// was already held.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn wire_watch(slot: &Arc<Mutex<Embedded>>) {
    let slot = Arc::clone(slot);
    std::thread::Builder::new()
        .name("aerie-watch".to_owned())
        .spawn(move || {
            let mut seen: Option<watch::Snapshot> = None;
            // The rows a `desktop` channel delivered are announced once each and then forgotten by
            // this set, not by the hub: the hub keeps them for a day so a window that starts late
            // still shows them (ADR 0034).
            let mut announced: std::collections::HashSet<String> = std::collections::HashSet::new();
            loop {
                // The first snapshot is the baseline and the one that matters most: a request that
                // arrives before it is taken would never be announced. So the watcher waits only a
                // moment until the hub has answered once, and a minute after that.
                std::thread::sleep(watch_interval(seen.is_some()));
                let address = slot.lock().expect("the address lock").address.clone();
                if address.is_empty() {
                    continue;
                }
                // A refused read is not news and not an error worth a message: the hub may be
                // restarting, and the next pass will say whether anything changed.
                let (Ok(status), Ok(secrets), Ok(approvals)) = block_on(async {
                    (
                        hub::window_view(&address, "status").await,
                        hub::window_view(&address, "secrets").await,
                        hub::window_view(&address, "approvals").await,
                    )
                }) else {
                    continue;
                };
                if let Ok(delivered) = block_on(hub::window_view(&address, "notifications")) {
                    for (id, title, body) in watch::delivered(&delivered) {
                        if announced.insert(id) {
                            notify::send(&title, &body);
                        }
                    }
                }
                let next = watch::snapshot(&status, &secrets, &approvals);
                if let Some(previous) = &seen {
                    for notice in watch::notices(previous, &next) {
                        notify::send(&notice.summary, &notice.body);
                    }
                }
                seen = Some(next);
            }
        })
        .ok();
}

/// How often the watcher asks the hub whether anything needs a person.
///
/// A minute is the order of the events: a secret request waits for a person, and a lease is held in
/// terms of minutes. Asking faster would be a poll nobody asked for; asking slower would make the
/// notification arrive after the person has found the problem themselves.
///
/// Before the first answer the wait is short, because that answer is the baseline: a window that
/// slept a minute first would have no snapshot at the moment a request arrived, and would learn
/// about it only by never reporting it.
#[must_use]
const fn watch_interval(seen: bool) -> std::time::Duration {
    if seen {
        WATCH_INTERVAL
    } else {
        WATCH_FIRST_INTERVAL
    }
}

/// The wait before the watcher has its baseline.
const WATCH_FIRST_INTERVAL: std::time::Duration = std::time::Duration::from_secs(2);

/// The wait between polls once it has one.
const WATCH_INTERVAL: std::time::Duration = std::time::Duration::from_secs(60);

/// Draws one read-only surface, or the sentence that says why it is empty.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn paint_surface(window: &AppWindow, page: i32, rows: &[PanelRow], message: &str) {
    let model = slint::ModelRc::new(slint::VecModel::from(rows.to_vec()));
    let message: slint::SharedString = message.into();
    match page {
        2 => {
            window.set_security_rows(model);
            window.set_security_message(message);
        }
        3 => {
            window.set_teams_rows(model);
            window.set_teams_message(message);
        }
        _ => {
            window.set_secrets_rows(model);
            window.set_secrets_message(message);
        }
    }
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
