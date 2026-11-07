//! The Aerie window, and the entry points that three platforms use to show it.
//!
//! One Slint source draws all seven surfaces at any width, so the desktop binary, the Android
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
        // One copy of the providers the settings surface holds, so a row that was clicked can fill
        // the fields without asking the hub a second time for what is already on screen.
        let providers = Arc::new(Mutex::new(Vec::<hub::ProviderInfo>::new()));
        start_own_hub(&window, &data_dir, &address);
        wire_setup(&window, &data_dir, &address);
        wire_chat(&window, &address);
        wire_surfaces(&window, &data_dir, &address, &providers);
        wire_settings(&window, &address, &providers);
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
            // A hub with no owner has one page that can do anything, so the window opens on it
            // rather than on a chat that can only refuse.
            if status.needs_setup {
                window.set_page(4);
            }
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
    // The conversation has a name so the hub's queue has something to key on. It is per window and
    // per process, because the window's conversation lives in memory and does not survive a restart.
    let conversation = Arc::new(format!(
        "window-{:x}-{:x}",
        std::process::id(),
        aerie_core::now_unix()
    ));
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
            // A message sent while a reply is on its way waits in the hub's queue. Refusing it (what
            // this did) is how a person learns the second thing they thought of was thrown away.
            if window.get_chat_busy() {
                window.set_chat_prompt(slint::SharedString::default());
                let address = slot.lock().expect("the address lock").address.clone();
                let conversation = Arc::clone(&conversation);
                let weak = weak.clone();
                std::thread::spawn(move || {
                    let outcome = block_on(hub::enqueue(&address, &conversation, &text));
                    let _ = slint::invoke_from_event_loop(move || {
                        let Some(window) = weak.upgrade() else {
                            return;
                        };
                        match outcome {
                            Ok((_, waiting)) => {
                                window.set_chat_queued(i32::try_from(waiting).unwrap_or(0));
                                window.set_chat_message(
                                    "queued: it will be sent when this reply arrives".into(),
                                );
                            }
                            Err(error) => window.set_chat_message(error.message().into()),
                        }
                    });
                });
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
            let slot_for_queue = Arc::clone(&slot);
            let conversation_for_queue = Arc::clone(&conversation);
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
                    paint_context(&window, &history);
                    // The queue is drained one message at a time, in order, so a person who sent
                    // three things sees three answers rather than one that addressed all of them.
                    drain_queue(&window, &slot_for_queue, &conversation_for_queue, &history);
                });
            });
        }
    });
}

/// Draws the context meter: the estimated tokens the conversation holds, and its window when the
/// installation has stated one.
///
/// The estimate is the router's own rule (four bytes to a token), so the number the window shows is
/// the number a route would use. A window is stated by `context`'s caller and defaults to zero,
/// which draws the count without a percentage rather than inventing a scale.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn paint_context(window: &AppWindow, history: &Arc<Mutex<Vec<hub::ChatMessage>>>) {
    let turns: Vec<aerie_store::context::Turn> = history
        .lock()
        .expect("the conversation lock")
        .iter()
        .map(|message| aerie_store::context::Turn::new(message.role, &message.content))
        .collect();
    let used = aerie_store::context::tokens(&turns);
    window.set_chat_tokens(i32::try_from(used).unwrap_or(i32::MAX));
}

/// Sends the first waiting message, if there is one.
///
/// The queue is drained after a reply rather than alongside it: two turns in flight would answer the
/// same conversation at once, which is what the queue exists to prevent.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn drain_queue(
    window: &AppWindow,
    slot: &Arc<Mutex<Embedded>>,
    conversation: &Arc<String>,
    history: &Arc<Mutex<Vec<hub::ChatMessage>>>,
) {
    let address = slot.lock().expect("the address lock").address.clone();
    let conversation = Arc::clone(conversation);
    let history = Arc::clone(history);
    let weak = window.as_weak();
    std::thread::spawn(move || {
        let Ok((waiting, _)) = block_on(hub::queue_head(&address, &conversation)) else {
            return;
        };
        let Ok(head) = block_on(hub::queue_claim(&address, &conversation)) else {
            return;
        };
        let Some((id, body)) = head else {
            let _ = slint::invoke_from_event_loop(move || {
                if let Some(window) = weak.upgrade() {
                    window.set_chat_queued(0);
                }
            });
            return;
        };
        // The window does not claim the message itself: the hub's `next` marks it sent, so a window
        // that restarts mid-drain cannot read the same message twice.
        let _ = id;
        let started = block_on(async {
            let messages = {
                let mut history = history.lock().expect("the conversation lock");
                history.push(hub::ChatMessage {
                    role: "user",
                    content: body.clone(),
                });
                history.clone()
            };
            match hub::chat(&address, &messages).await {
                Ok(reply) => Ok(reply),
                Err(error) => {
                    // A refusal is not a turn: the question leaves the transcript so the next
                    // prompt does not carry a message the hub never answered.
                    history.lock().expect("the conversation lock").pop();
                    Err(error)
                }
            }
        });
        let _ = slint::invoke_from_event_loop(move || {
            let Some(window) = weak.upgrade() else {
                return;
            };
            window.set_chat_queued(i32::try_from(waiting.saturating_sub(1)).unwrap_or(0));
            match started {
                Ok(reply) => {
                    history
                        .lock()
                        .expect("the conversation lock")
                        .push(hub::ChatMessage {
                            role: "assistant",
                            content: reply,
                        });
                    paint_chat(&window, &history);
                }
                Err(error) => window.set_chat_message(error.message().into()),
            }
        });
    });
}

/// Draws the conversation as it stands./// Draws the conversation as it stands.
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

/// Connects the read-only surfaces to the hub, and the files surface to the machine.
///
/// A surface is read when it is chosen, not when the window opens: a person who never opens Secrets
/// costs one read fewer, and the answer is as fresh as the click. The reads run on a thread of their
/// own for the same reason the chat does. The files are the exception: they are on this machine, so
/// listing them is a directory read and not a request.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn wire_surfaces(
    window: &AppWindow,
    data_dir: &Path,
    slot: &Arc<Mutex<Embedded>>,
    providers: &Arc<Mutex<Vec<hub::ProviderInfo>>>,
) {
    window.on_page_chosen({
        let weak = window.as_weak();
        let slot = Arc::clone(slot);
        let providers = Arc::clone(providers);
        let dir = data_dir.to_path_buf();
        move |page| match page {
            // The data directory, read here because that is where it is.
            1 => {
                if let Some(window) = weak.upgrade() {
                    let rows = surfaces::files(&dir);
                    paint_surface(&window, page, &rows, "");
                }
            }
            // The provider list, which the settings fields are filled from.
            3 => {
                if let Some(window) = weak.upgrade() {
                    load_providers(&window, &slot, &providers);
                }
            }
            2 | 5 | 6 => {
                let address = slot.lock().expect("the address lock").address.clone();
                if address.is_empty() {
                    return;
                }
                let weak = weak.clone();
                std::thread::spawn(move || {
                    let outcome = block_on(async {
                        let rows = match page {
                            2 => {
                                let answer = hub::window_view(&address, "secrets").await?;
                                surfaces::secrets(&answer)
                            }
                            5 => {
                                let status = hub::window_view(&address, "status").await?;
                                let approvals = hub::window_view(&address, "approvals").await?;
                                let persist = hub::window_view(&address, "persist").await?;
                                surfaces::security(&status, &approvals, &persist)
                            }
                            _ => {
                                let answer = hub::window_view(&address, "teams").await?;
                                surfaces::teams(&answer)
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
            _ => {}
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
        1 => {
            window.set_files_rows(model);
            window.set_files_message(message);
        }
        2 => {
            window.set_secrets_rows(model);
            window.set_secrets_message(message);
        }
        5 => {
            window.set_security_rows(model);
            window.set_security_message(message);
        }
        _ => {
            window.set_teams_rows(model);
            window.set_teams_message(message);
        }
    }
}

/// Reads the providers and draws them, keeping the values a clicked row fills in.
///
/// The list is the hub's, so the surface shows what is stored rather than what was typed. The cache
/// is the same list, which is what lets a click fill the fields without a second request.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn load_providers(
    window: &AppWindow,
    slot: &Arc<Mutex<Embedded>>,
    cache: &Arc<Mutex<Vec<hub::ProviderInfo>>>,
) {
    let address = slot.lock().expect("the address lock").address.clone();
    if address.is_empty() {
        return;
    }
    match block_on(hub::providers(&address)) {
        Ok(providers) => paint_providers(window, cache, providers),
        // A hub that cannot be asked is a line on the surface, not a silent empty list: the fields
        // below it would otherwise look like a provider that was deleted.
        Err(error) => window.set_settings_message(error.message().into()),
    }
}

/// Draws one list of providers, and keeps it for the fields.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn paint_providers(
    window: &AppWindow,
    cache: &Arc<Mutex<Vec<hub::ProviderInfo>>>,
    providers: Vec<hub::ProviderInfo>,
) {
    let rows: Vec<PanelRow> = providers
        .iter()
        .map(|provider| PanelRow {
            title: provider.name.clone().into(),
            detail: format!(
                "{} · {} · {} · {}",
                if provider.enabled {
                    "enabled"
                } else {
                    "disabled"
                },
                provider.base_url,
                if provider.models.is_empty() {
                    "no models".to_owned()
                } else {
                    provider.models.join(", ")
                },
                if provider.has_key {
                    "key stored"
                } else {
                    "no key"
                }
            )
            .into(),
        })
        .collect();
    *cache.lock().expect("the provider cache") = providers;
    window.set_provider_rows(slint::ModelRc::new(slint::VecModel::from(rows)));
}

/// Connects the settings surface: the provider that answers, and the name of the installation.
///
/// This is the one surface that writes. The write is the hub's own route, which refuses a peer that
/// is not on this machine (ADR 0037), so the window is a convenience over an authority it does not
/// hold: a second client on another host cannot reach it.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn wire_settings(
    window: &AppWindow,
    slot: &Arc<Mutex<Embedded>>,
    providers: &Arc<Mutex<Vec<hub::ProviderInfo>>>,
) {
    window.on_provider_chosen({
        let weak = window.as_weak();
        let cache = Arc::clone(providers);
        move |name| {
            let Some(window) = weak.upgrade() else {
                return;
            };
            let found = cache
                .lock()
                .expect("the provider cache")
                .iter()
                .find(|provider| provider.name == name.as_str())
                .cloned();
            let Some(provider) = found else {
                return;
            };
            window.set_settings_name(provider.name.into());
            window.set_settings_base_url(provider.base_url.into());
            window.set_settings_models(provider.models.join(", ").into());
            window.set_settings_enabled(provider.enabled);
            // The key is never read back, so a field that kept the old value would be a value the
            // surface does not have. Empty is "keep the stored one", which is the only honest
            // thing this surface can say about a credential it cannot see.
            window.set_settings_api_key("".into());
            window.set_settings_message(
                if provider.has_key {
                    "A key is stored. Leave the field empty to keep it, or type a new one."
                } else {
                    "No key is stored for this provider."
                }
                .into(),
            );
        }
    });

    window.on_provider_save({
        let weak = window.as_weak();
        let slot = Arc::clone(slot);
        let cache = Arc::clone(providers);
        move |name, base_url, models, api_key, enabled| {
            let address = slot.lock().expect("the address lock").address.clone();
            if address.is_empty() {
                return;
            }
            let weak = weak.clone();
            let cache = Arc::clone(&cache);
            std::thread::spawn(move || {
                let outcome = block_on(hub::save_provider(
                    &address,
                    name.as_str(),
                    base_url.as_str(),
                    models.as_str(),
                    api_key.as_str(),
                    enabled,
                ));
                let _ = slint::invoke_from_event_loop(move || {
                    let Some(window) = weak.upgrade() else {
                        return;
                    };
                    match outcome {
                        Ok(list) => {
                            paint_providers(&window, &cache, list);
                            // The key is stored or refused by now, so the field is cleared: a
                            // typed key that stayed there would be sent again on the next save.
                            window.set_settings_api_key("".into());
                            window.set_settings_message(
                                "Saved. The next message uses this provider.".into(),
                            );
                        }
                        Err(error) => window.set_settings_message(error.message().into()),
                    }
                });
            });
        }
    });

    window.on_settings_discover({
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
                            window.set_settings_models(models.join(", ").into());
                            window.set_settings_message(
                                format!("{} models found.", models.len()).into(),
                            );
                        }
                        Err(error) => window.set_settings_message(error.message().into()),
                    }
                });
            });
        }
    });

    window.on_settings_refresh({
        let weak = window.as_weak();
        let slot = Arc::clone(slot);
        let cache = Arc::clone(providers);
        move || {
            if let Some(window) = weak.upgrade() {
                load_providers(&window, &slot, &cache);
            }
        }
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
