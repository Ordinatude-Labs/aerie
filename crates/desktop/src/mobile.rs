//! The phone client's wiring: a remote hub connection, settings, local history, and chat.
//!
//! Desktop wiring talks to its embedded hub over the loopback `/window/` prefix. A phone has no
//! loopback hub, so this module binds the same Slint window to a remote hub's bearer-key API:
//! settings saves the address and key (Keychain on iOS), and chat sends turns to
//! `/v1/chat/completions`. Conversations, search, export, attachments, and the offline queue live
//! in [`crate::mobile_store`]; everything that changes a Slint property happens on the event loop
//! through `invoke_from_event_loop`.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use aerie_core::AerieError;
use slint::{ComponentHandle as _, Model as _, ModelRc, VecModel};

use crate::mobile_store::{self, Attachment, Store};
use crate::remote::{self, Message, RemoteConfig};
use crate::{
    AppWindow, AttachedFile, BotRow, ChatOutlineRow, ChatRow, ChatSearchRow, ConversationRow,
};

/// Shared state behind the phone window's callbacks.
struct PhoneState {
    data_dir: PathBuf,
    config: Mutex<Option<RemoteConfig>>,
    store: Mutex<Store>,
    files: Mutex<Vec<Attachment>>,
}

/// Binds the phone window's callbacks and restores the saved hub connection.
pub fn wire(window: &AppWindow) {
    let data_dir = remote::default_data_dir();
    let _ = std::fs::create_dir_all(&data_dir);
    let mut store = mobile_store::load(&data_dir);
    // Restore the newest conversation when the last open one is missing or empty.
    if mobile_store::current(&store).is_none() {
        let newest = store
            .conversations
            .iter()
            .filter(|row| !row.messages.is_empty())
            .max_by_key(|row| row.updated_at)
            .map(|row| row.id.clone());
        store.current = newest;
    }
    let state = Arc::new(PhoneState {
        data_dir,
        config: Mutex::new(None),
        store: Mutex::new(store),
        files: Mutex::new(Vec::new()),
    });

    initial_paint(window);
    paint_chat(window, &state);
    paint_files(window, &state);
    let saved = remote::load_config(&state.data_dir);
    if let Some(config) = saved.clone() {
        window.set_hub_address(config.address.clone().into());
        window.set_hub_ca(config.ca_pem.clone().into());
        window.set_hub_key_stored(true);
        window.set_status_line("Connecting to the hub…".into());
        if let Ok(mut slot) = state.config.lock() {
            *slot = Some(config.clone());
        }
        verify(window.as_weak(), Arc::clone(&state), config, false);
    } else {
        window.set_status_line("No hub configured".into());
        window.set_status_detail("Enter a hub address and API key in Settings → Hub.".into());
        if window.get_chat_rows().row_count() == 0 {
            window.set_chat_message("Connect to a hub to start a conversation.".into());
        }
        window.set_hub_message(
            "Enter the hub address and an API key, then choose Save and connect.".into(),
        );
        window.set_settings_section(0);
        window.set_settings_open(true);
    }

    wire_settings(window, &state);
    wire_chat(window, &state);
}

/// Paints the window's own mark, one bot row, and the empty remote conversation.
fn initial_paint(window: &AppWindow) {
    window.set_app_icon(crate::icon::mark());
    paint_bot(window, "Remote hub");
    window.set_bot_index(0);
    window.set_chat_title("Aerie".into());
    window.set_chat_rows(ModelRc::new(VecModel::from(Vec::<ChatRow>::new())));
    window.set_chat_models(ModelRc::new(VecModel::from(vec![
        slint::SharedString::from("Aerie"),
    ])));
    window.set_chat_model(0);
    window.set_chat_busy(false);
    window.set_chat_model_ready(false);
    window.set_chat_message("".into());
    window.set_chat_action_message("".into());
    window.set_chat_retry_available(false);
    window.set_chat_queued(0);
    window.set_chat_files(ModelRc::new(VecModel::from(Vec::<AttachedFile>::new())));
    window.set_chat_file_message("".into());
    window.set_chat_outline_rows(ModelRc::new(VecModel::from(Vec::<ChatOutlineRow>::new())));
    window.set_chat_search_rows(ModelRc::new(VecModel::from(Vec::<ChatSearchRow>::new())));
    window.set_chat_history_rows(ModelRc::new(VecModel::from(Vec::<ConversationRow>::new())));
    window.set_chat_history_open(false);
    window.set_chat_history_message("".into());
    window.set_chat_export_message("".into());
    window.set_chat_search_message("".into());
    window.set_chat_filter_index(-1);
    window.set_chat_filter_label("".into());
    window.set_picker_available(platform::picker_available());
    window.set_hub_ca("".into());
    window.set_hub_busy(false);
    window.set_hub_key_stored(false);
    window.set_hub_message("".into());
}

/// Keeps the phone's single bot row naming the remote hub.
fn paint_bot(window: &AppWindow, detail: &str) {
    let bot = BotRow {
        name: "Aerie".into(),
        detail: detail.into(),
        role: "Assistant".into(),
        squad: "".into(),
        supervisor: false,
        icon: crate::icon::bot(crate::icon::DEFAULT),
        color: crate::icon::DEFAULT.into(),
    };
    window.set_bots(ModelRc::new(VecModel::from(vec![bot])));
    window.set_bot_names(ModelRc::new(VecModel::from(vec![
        slint::SharedString::from("Aerie"),
    ])));
}

/// Runs one future on a temporary Tokio runtime.
fn block_on<F: std::future::Future>(future: F) -> Result<F::Output, AerieError> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|error| {
            AerieError::Storage(format!("the network runtime could not start: {error}"))
        })?;
    Ok(runtime.block_on(future))
}

/// Checks one saved or newly typed connection, then paints the result.
fn verify(
    weak: slint::Weak<AppWindow>,
    state: Arc<PhoneState>,
    config: RemoteConfig,
    persist_config: bool,
) {
    let Some(window) = weak.upgrade() else {
        return;
    };
    window.set_hub_busy(true);
    window.set_hub_message("Connecting…".into());
    window.set_status_line("Connecting to the hub…".into());
    let address = config.address.clone();
    std::thread::spawn(move || {
        let result = match platform::biometric_unlock("Unlock Aerie to connect to your hub") {
            platform::Biometric::Failed => {
                Err(AerieError::Config("the device did not unlock".to_owned()))
            }
            _ => block_on(remote::models(&config)).and_then(|answer| answer),
        };
        let _ = slint::invoke_from_event_loop(move || {
            let Some(window) = weak.upgrade() else {
                return;
            };
            window.set_hub_busy(false);
            match result {
                Ok(models) => {
                    let mut save_note = String::new();
                    if persist_config
                        && let Err(error) = remote::save_config(&state.data_dir, &config)
                    {
                        save_note = format!(" (the connection was not saved: {})", error.message());
                    }
                    if let Ok(mut slot) = state.config.lock() {
                        *slot = Some(config.clone());
                    }
                    window.set_hub_address(config.address.clone().into());
                    window.set_hub_ca(config.ca_pem.clone().into());
                    window.set_hub_key("".into());
                    window.set_hub_key_stored(true);
                    window.set_status_line(format!("Connected · {}", config.address).into());
                    window.set_status_detail(
                        format!(
                            "Remote hub {} · models: {}",
                            config.address,
                            models.join(", ")
                        )
                        .into(),
                    );
                    window.set_chat_model_ready(true);
                    window.set_chat_model_reason(format!("Remote hub · {}", config.address).into());
                    window.set_chat_message("".into());
                    window.set_hub_message(
                        format!("Connected to {}.{}", config.address, save_note).into(),
                    );
                    paint_bot(&window, &format!("Remote hub · {}", config.address));
                    window.set_settings_open(false);
                    paint_chat(&window, &state);
                    pump_queue(weak.clone(), Arc::clone(&state));
                }
                Err(error) => {
                    window.set_status_line("Hub unreachable".into());
                    window.set_status_detail(error.message().into());
                    window
                        .set_hub_message(format!("Could not connect: {}", error.message()).into());
                    window.set_chat_message(format!("Hub unreachable: {}", error.message()).into());
                    if !persist_config || window.get_hub_address().as_str() != address {
                        window.set_settings_open(true);
                    }
                    window.set_settings_section(0);
                }
            }
        });
    });
}

/// Wires settings, the hub connection card, and the phone's Hub button.
fn wire_settings(window: &AppWindow, state: &Arc<PhoneState>) {
    window.on_settings_toggle({
        let weak = window.as_weak();
        move || {
            let Some(window) = weak.upgrade() else {
                return;
            };
            let open = !window.get_settings_open();
            window.set_settings_open(open);
            if open {
                window.set_settings_section(0);
                window.set_settings_last_section(0);
            }
        }
    });
    window.on_settings_section_changed({
        let weak = window.as_weak();
        move |_section| {
            let Some(window) = weak.upgrade() else {
                return;
            };
            window.set_settings_section(0);
            window.set_settings_last_section(0);
        }
    });
    window.on_hub_open_request({
        let weak = window.as_weak();
        move || {
            let Some(window) = weak.upgrade() else {
                return;
            };
            window.set_settings_section(0);
            window.set_settings_last_section(0);
            window.set_settings_open(true);
        }
    });
    window.on_hub_connect({
        let weak = window.as_weak();
        let state = Arc::clone(state);
        move |address, api_key, ca_pem| {
            let Some(window) = weak.upgrade() else {
                return;
            };
            if window.get_hub_busy() {
                return;
            }
            let address = address.trim().to_owned();
            let typed_key = api_key.trim().to_owned();
            let saved = state
                .config
                .lock()
                .ok()
                .and_then(|slot| slot.clone())
                .filter(|config| config.address == address);
            let api_key = if typed_key.is_empty() {
                saved
                    .as_ref()
                    .map(|config| config.api_key.clone())
                    .unwrap_or_default()
            } else {
                typed_key
            };
            let key = window.get_hub_client_key();
            window.set_hub_client_key("".into());
            let identity = match remote::client_identity(&window.get_hub_client_chain(), &key) {
                Ok(identity) if identity.is_empty() => {
                    saved.map(|config| config.identity).unwrap_or_default()
                }
                Ok(identity) => identity,
                Err(error) => {
                    window.set_hub_message(error.message().into());
                    return;
                }
            };
            window.set_hub_client_chain("".into());
            let config = RemoteConfig {
                address,
                api_key,
                identity,
                ca_pem: ca_pem.trim().to_owned(),
            };
            if let Err(error) = remote::target(&config.address) {
                window.set_hub_message(error.message().into());
                return;
            }
            if config.api_key.trim().is_empty() {
                window.set_hub_message("Enter the hub API key.".into());
                return;
            }
            verify(weak.clone(), Arc::clone(&state), config, true);
        }
    });
}

/// Wires the phone's chat callbacks to the remote hub and local store.
fn wire_chat(window: &AppWindow, state: &Arc<PhoneState>) {
    wire_delivery(window, state);
    wire_session(window, state);
    wire_picker(window, state);
    wire_files(window, state);
    wire_quote_and_copy(window, state);
    wire_copy_blocks(window, state);
    wire_options(window);
    wire_history(window, state);
    wire_search(window, state);
    wire_outline(window, state);
    wire_export(window, state);
}

fn wire_delivery(window: &AppWindow, state: &Arc<PhoneState>) {
    window.on_chat_send({
        let weak = window.as_weak();
        let state = Arc::clone(state);
        move |prompt| {
            let Some(window) = weak.upgrade() else {
                return;
            };
            send_prompt(&window, &state, prompt.to_string());
        }
    });
    window.on_chat_retry({
        let weak = window.as_weak();
        let state = Arc::clone(state);
        move || {
            let Some(window) = weak.upgrade() else {
                return;
            };
            retry_current(&window, &state);
        }
    });
}

fn wire_session(window: &AppWindow, state: &Arc<PhoneState>) {
    window.on_chat_new({
        let weak = window.as_weak();
        let state = Arc::clone(state);
        move || {
            let Some(window) = weak.upgrade() else {
                return;
            };
            if let Ok(mut store) = state.store.lock() {
                mobile_store::detach(&mut store, false);
                mobile_store::start_new(&mut store);
                let _ = mobile_store::save(&state.data_dir, &store);
            }
            if let Ok(mut files) = state.files.lock() {
                files.clear();
            }
            window.set_chat_busy(false);
            window.set_chat_elapsed(0);
            window.set_chat_title("Aerie".into());
            window.set_chat_message("".into());
            window.set_chat_file_message("".into());
            window.set_chat_export_message("".into());
            window.set_chat_search_message("".into());
            window.set_chat_history_open(false);
            window.set_chat_retry_available(false);
            paint_files(&window, &state);
            paint_chat(&window, &state);
        }
    });
    window.on_chat_stop({
        let weak = window.as_weak();
        let state = Arc::clone(state);
        move || {
            let Some(window) = weak.upgrade() else {
                return;
            };
            if let Ok(mut store) = state.store.lock() {
                mobile_store::detach(&mut store, true);
            }
            window.set_chat_busy(false);
            window.set_chat_message(
                "Stopped waiting for the hub. The request may still finish on the hub.".into(),
            );
            paint_chat(&window, &state);
        }
    });
}

fn wire_picker(window: &AppWindow, state: &Arc<PhoneState>) {
    window.on_chat_attach({
        let weak = window.as_weak();
        let state = Arc::clone(state);
        move || {
            let Some(window) = weak.upgrade() else {
                return;
            };
            let count = state.files.lock().map(|files| files.len()).unwrap_or(0);
            if count >= mobile_store::MAX_ATTACHMENTS {
                window.set_chat_file_message(
                    format!(
                        "a message carries at most {} files",
                        mobile_store::MAX_ATTACHMENTS
                    )
                    .into(),
                );
                return;
            }
            window.set_chat_file_message("Choose a text file…".into());
            let weak = weak.clone();
            let state = Arc::clone(&state);
            std::thread::spawn(move || {
                let picked = platform::pick_file();
                let _ = slint::invoke_from_event_loop(move || {
                    let Some(window) = weak.upgrade() else {
                        return;
                    };
                    match picked {
                        Ok(Some(path)) => add_attachments(&window, &state, &[path]),
                        Ok(None) => {
                            window.set_chat_file_message("".into());
                        }
                        Err(error) => window.set_chat_file_message(error.into()),
                    }
                });
            });
        }
    });
}

fn wire_files(window: &AppWindow, state: &Arc<PhoneState>) {
    window.on_chat_attach_path({
        let weak = window.as_weak();
        let state = Arc::clone(state);
        move |path| {
            let Some(window) = weak.upgrade() else {
                return;
            };
            let path = path.trim().to_owned();
            if path.is_empty() {
                return;
            }
            add_attachments(&window, &state, &[PathBuf::from(path)]);
        }
    });
    window.on_chat_detach({
        let weak = window.as_weak();
        let state = Arc::clone(state);
        move |index| {
            let Some(window) = weak.upgrade() else {
                return;
            };
            if let Ok(mut files) = state.files.lock()
                && let Ok(index) = usize::try_from(index)
                && index < files.len()
            {
                files.remove(index);
            }
            paint_files(&window, &state);
        }
    });
}

fn wire_quote_and_copy(window: &AppWindow, state: &Arc<PhoneState>) {
    window.on_chat_quote({
        let weak = window.as_weak();
        let state = Arc::clone(state);
        move |index| {
            let Some(window) = weak.upgrade() else {
                return;
            };
            let messages = state
                .store
                .lock()
                .map(|store| mobile_store::current_messages(&store))
                .unwrap_or_default();
            if let Some(message) = usize::try_from(index)
                .ok()
                .and_then(|index| messages.get(index))
            {
                let shown = message
                    .content
                    .split("\n\nattached:")
                    .next()
                    .unwrap_or(&message.content);
                window.set_chat_prompt(shown.to_owned().into());
            }
        }
    });
    window.on_chat_copy({
        let weak = window.as_weak();
        let state = Arc::clone(state);
        move |index| {
            let Some(window) = weak.upgrade() else {
                return;
            };
            let messages = state
                .store
                .lock()
                .map(|store| mobile_store::current_messages(&store))
                .unwrap_or_default();
            if let Some(message) = usize::try_from(index)
                .ok()
                .and_then(|index| messages.get(index))
                && platform::copy_text(&message.content)
            {
                window.set_chat_action_message("Copied.".into());
            } else {
                window.set_chat_action_message("Copy is not available on this build.".into());
            }
        }
    });
}

fn wire_copy_blocks(window: &AppWindow, state: &Arc<PhoneState>) {
    window.on_chat_copy_code({
        let weak = window.as_weak();
        let state = Arc::clone(state);
        move |index, _block| {
            let Some(window) = weak.upgrade() else {
                return;
            };
            let messages = state
                .store
                .lock()
                .map(|store| mobile_store::current_messages(&store))
                .unwrap_or_default();
            if let Some(message) = usize::try_from(index)
                .ok()
                .and_then(|index| messages.get(index))
                && platform::copy_text(&message.content)
            {
                window.set_chat_action_message("Copied.".into());
            } else {
                window.set_chat_action_message("Copy is not available on this build.".into());
            }
        }
    });
    window.on_chat_copy_link({
        let weak = window.as_weak();
        move |url| {
            let Some(window) = weak.upgrade() else {
                return;
            };
            if platform::copy_text(&url) {
                window.set_chat_action_message("Copied the link.".into());
            } else {
                window.set_chat_action_message("Copy is not available on this build.".into());
            }
        }
    });
}

fn wire_options(window: &AppWindow) {
    window.on_chat_model_chosen({
        let weak = window.as_weak();
        move |index| {
            if let Some(window) = weak.upgrade() {
                window.set_chat_model(index);
            }
        }
    });
    window.on_chat_latency_chosen({
        let weak = window.as_weak();
        move |index| {
            if let Some(window) = weak.upgrade() {
                window.set_chat_latency(index);
            }
        }
    });
}

fn wire_history(window: &AppWindow, state: &Arc<PhoneState>) {
    window.on_chat_history_toggle({
        let weak = window.as_weak();
        let state = Arc::clone(state);
        move || {
            let Some(window) = weak.upgrade() else {
                return;
            };
            let open = !window.get_chat_history_open();
            window.set_chat_history_open(open);
            if open {
                paint_history(&window, &state);
            } else {
                window.set_chat_history_message("".into());
            }
        }
    });
    window.on_chat_history_chosen({
        let weak = window.as_weak();
        let state = Arc::clone(state);
        move |id| {
            let Some(window) = weak.upgrade() else {
                return;
            };
            let opened = if let Ok(mut store) = state.store.lock() {
                let opened = mobile_store::open(&mut store, id.as_str());
                if opened {
                    let _ = mobile_store::save(&state.data_dir, &store);
                }
                opened
            } else {
                false
            };
            if opened {
                window.set_chat_history_open(false);
                window.set_chat_message("".into());
                window.set_chat_filter_index(-1);
                window.set_chat_filter_label("".into());
                paint_chat(&window, &state);
            }
        }
    });
}

fn wire_search(window: &AppWindow, state: &Arc<PhoneState>) {
    window.on_chat_search_requested({
        let weak = window.as_weak();
        let state = Arc::clone(state);
        move |query| {
            let Some(window) = weak.upgrade() else {
                return;
            };
            let query = query.trim().to_owned();
            if query.is_empty() {
                window.set_chat_search_rows(ModelRc::new(VecModel::from(
                    Vec::<ChatSearchRow>::new(),
                )));
                window.set_chat_search_message("".into());
                return;
            }
            let hits = state
                .store
                .lock()
                .map(|store| mobile_store::search(&store, &query))
                .unwrap_or_default();
            let rows: Vec<ChatSearchRow> = hits
                .into_iter()
                .map(|hit| ChatSearchRow {
                    title: hit.title.into(),
                    detail: hit.detail.into(),
                    excerpt: hit.excerpt.into(),
                    conversation: hit.conversation.into(),
                    index: hit.index,
                })
                .collect();
            let empty = rows.is_empty();
            window.set_chat_search_rows(ModelRc::new(VecModel::from(rows)));
            window.set_chat_search_message(if empty {
                format!("No matches for \"{query}\".").into()
            } else {
                "".into()
            });
        }
    });
    window.on_chat_search_chosen({
        let weak = window.as_weak();
        let state = Arc::clone(state);
        move |conversation, index| {
            let Some(window) = weak.upgrade() else {
                return;
            };
            let conversation = conversation.trim().to_owned();
            if !conversation.is_empty() {
                window.invoke_chat_history_chosen(conversation.into());
                return;
            }
            if let Ok(mut store) = state.store.lock() {
                store.filter = usize::try_from(index).ok();
            }
            paint_chat(&window, &state);
        }
    });
}

fn wire_outline(window: &AppWindow, state: &Arc<PhoneState>) {
    window.on_chat_outline_chosen({
        let weak = window.as_weak();
        let state = Arc::clone(state);
        move |index| {
            let Some(window) = weak.upgrade() else {
                return;
            };
            let index = usize::try_from(index).ok();
            if let Ok(mut store) = state.store.lock() {
                store.filter = if store.filter == index { None } else { index };
            }
            paint_chat(&window, &state);
        }
    });
    window.on_chat_filter_clear({
        let weak = window.as_weak();
        let state = Arc::clone(state);
        move || {
            let Some(window) = weak.upgrade() else {
                return;
            };
            if let Ok(mut store) = state.store.lock() {
                store.filter = None;
            }
            paint_chat(&window, &state);
        }
    });
}

fn wire_export(window: &AppWindow, state: &Arc<PhoneState>) {
    window.on_chat_export({
        let weak = window.as_weak();
        let state = Arc::clone(state);
        move |raw_path| {
            let Some(window) = weak.upgrade() else {
                return;
            };
            let raw_path = raw_path.trim().to_owned();
            let conversation = state
                .store
                .lock()
                .ok()
                .and_then(|store| mobile_store::current(&store).cloned());
            let Some(conversation) = conversation else {
                window.set_chat_export_message("Nothing to export yet.".into());
                return;
            };
            if conversation.messages.is_empty() {
                window.set_chat_export_message("Nothing to export yet.".into());
                return;
            }
            let path = match mobile_store::export_path(&state.data_dir, &raw_path) {
                Ok(path) => path,
                Err(error) => {
                    window.set_chat_export_message(error.message().into());
                    return;
                }
            };
            let markdown = mobile_store::markdown(&conversation);
            let outcome = (|| -> std::result::Result<(), String> {
                if let Some(parent) = path.parent() {
                    std::fs::create_dir_all(parent)
                        .map_err(|error| format!("cannot create {}: {error}", parent.display()))?;
                }
                std::fs::write(&path, markdown.as_bytes())
                    .map_err(|error| format!("cannot write {}: {error}", path.display()))
            })();
            match outcome {
                Ok(()) => window.set_chat_export_message(
                    format!(
                        "Exported {} message(s) to {}",
                        conversation.messages.len(),
                        path.display()
                    )
                    .into(),
                ),
                Err(error) => window.set_chat_export_message(error.into()),
            }
        }
    });
}

/// Adds chosen files to the composer, reporting each refusal.
fn add_attachments(window: &AppWindow, state: &PhoneState, paths: &[PathBuf]) {
    let mut refused = Vec::new();
    if let Ok(mut files) = state.files.lock() {
        for path in paths {
            if files.len() >= mobile_store::MAX_ATTACHMENTS {
                refused.push(format!(
                    "a message carries at most {} files",
                    mobile_store::MAX_ATTACHMENTS
                ));
                break;
            }
            match mobile_store::read_attachment(path) {
                Ok(file) => files.push(file),
                Err(error) => refused.push(error.message().to_owned()),
            }
        }
    }
    paint_files(window, state);
    window.set_chat_file_message(if refused.is_empty() {
        "".into()
    } else {
        refused.join("; ").into()
    });
}

/// Draws the chips of the files the composer carries.
fn paint_files(window: &AppWindow, state: &PhoneState) {
    let rows: Vec<AttachedFile> = state
        .files
        .lock()
        .map(|files| {
            files
                .iter()
                .map(|file| AttachedFile {
                    is_image: false,
                    thumbnail: slint::Image::default(),
                    preview: file.text.chars().take(600).collect::<String>().into(),
                    name: file.name.clone().into(),
                    detail: mobile_store::format_bytes(file.bytes()).into(),
                })
                .collect()
        })
        .unwrap_or_default();
    window.set_chat_files(ModelRc::new(VecModel::from(rows)));
}

/// Draws stored local conversations in the history panel.
fn paint_history(window: &AppWindow, state: &PhoneState) {
    let rows: Vec<ConversationRow> = state
        .store
        .lock()
        .map(|store| {
            mobile_store::history(&store, aerie_core::now_unix())
                .into_iter()
                .map(|(id, title, detail)| ConversationRow {
                    id: id.into(),
                    title: title.into(),
                    detail: detail.into(),
                })
                .collect()
        })
        .unwrap_or_default();
    window.set_chat_history_rows(ModelRc::new(VecModel::from(rows)));
    window.set_chat_history_message("".into());
}

/// Records a new prompt and starts sending the queue.
fn send_prompt(window: &AppWindow, state: &Arc<PhoneState>, prompt: String) {
    if window.get_chat_busy() {
        return;
    }
    let config = state.config.lock().ok().and_then(|slot| slot.clone());
    if config.is_none() {
        window.set_chat_message("Connect to a hub first in Settings → Hub.".into());
        window.set_settings_section(0);
        window.set_settings_open(true);
        return;
    }
    let prompt = prompt.trim().to_owned();
    if prompt.is_empty() {
        return;
    }
    let files = state
        .files
        .lock()
        .map(|mut files| std::mem::take(&mut *files))
        .unwrap_or_default();
    let now = aerie_core::now_unix();
    let sent = mobile_store::compose(&prompt, &files);
    let shown = mobile_store::shown(&prompt, &files);
    let names: Vec<String> = files.iter().map(|file| file.name.clone()).collect();
    let title = {
        let Ok(mut store) = state.store.lock() else {
            return;
        };
        let id = mobile_store::ensure_current(&mut store, now);
        mobile_store::record_user(&mut store, &id, sent.clone(), shown, names, now);
        mobile_store::enqueue(&mut store, &id, sent, now);
        store.filter = None;
        let title = mobile_store::current(&store)
            .map(|row| row.title.clone())
            .unwrap_or_else(|| "Aerie".to_owned());
        let _ = mobile_store::save(&state.data_dir, &store);
        title
    };
    window.set_chat_prompt("".into());
    window.set_chat_message("".into());
    window.set_chat_file_message("".into());
    window.set_chat_action_message("".into());
    window.set_chat_title(title.into());
    paint_files(window, state);
    paint_chat(window, state);
    pump_queue(window.as_weak(), Arc::clone(state));
}

/// Re-asks the last question, or sends the queued front again.
fn retry_current(window: &AppWindow, state: &Arc<PhoneState>) {
    if window.get_chat_busy() {
        return;
    }
    {
        let Ok(mut store) = state.store.lock() else {
            return;
        };
        if mobile_store::queued(&store) > 0 {
            // A queued prompt is already present; reconnect and send it.
        } else {
            let Some(id) = store.current.clone() else {
                return;
            };

            let Some(last) = store
                .conversations
                .iter()
                .find(|row| row.id == id)
                .and_then(|row| row.messages.iter().rev().find(|m| m.role == "user"))
                .cloned()
            else {
                return;
            };
            mobile_store::enqueue(
                &mut store,
                &id,
                last.request_content().to_owned(),
                aerie_core::now_unix(),
            );
        }
        let _ = mobile_store::save(&state.data_dir, &store);
    }
    window.set_chat_message("".into());
    paint_chat(window, state);
    pump_queue(window.as_weak(), Arc::clone(state));
}

/// Update the waiting count only after persisting the dispatch.
fn dispatch_next(window: &AppWindow, state: &PhoneState) -> Option<mobile_store::QueuedTurn> {
    let mut store = state.store.lock().ok()?;
    let result = mobile_store::dispatch(&mut store, &state.data_dir);
    window.set_chat_queued(i32::try_from(mobile_store::queued(&store)).unwrap_or(i32::MAX));
    result.unwrap_or_else(|error| {
        window.set_chat_message(error.to_string().into());
        None
    })
}

/// Sends the oldest queued prompt when a connection is available and the window is idle.
fn pump_queue(weak: slint::Weak<AppWindow>, state: Arc<PhoneState>) {
    let Some(window) = weak.upgrade() else {
        return;
    };
    if window.get_chat_busy() {
        return;
    }
    let config = state.config.lock().ok().and_then(|slot| slot.clone());
    let Some(config) = config else {
        return;
    };
    let Some(turn) = dispatch_next(&window, &state) else {
        return;
    };
    window.set_chat_busy(true);
    window.set_chat_elapsed(0);
    window.set_chat_retry_available(false);
    paint_chat(&window, &state);
    let weak = weak.clone();
    let state = Arc::clone(&state);
    std::thread::spawn(move || {
        let messages = vec![Message {
            role: "user".to_owned(),
            content: turn.sent.clone(),
            sent: String::new(),
            created_at: turn.created_at,
            attachments: Vec::new(),
        }];
        let result = block_on(remote::chat(&config, &messages)).and_then(|answer| answer);
        let _ = slint::invoke_from_event_loop(move || {
            finish_request(weak, state, turn, result);
        });
    });
}

fn finish_request(
    weak: slint::Weak<AppWindow>,
    state: Arc<PhoneState>,
    turn: mobile_store::QueuedTurn,
    result: Result<String, AerieError>,
) {
    let Some(window) = weak.upgrade() else {
        return;
    };
    let offline = result.as_ref().is_err_and(remote::is_offline);
    let message = match &result {
        Ok(_) => String::new(),
        Err(_) if offline => "Offline. The message is queued for reconnect.".into(),
        Err(error) => format!("The hub could not answer: {}", error.message()),
    };
    let success = result.is_ok();
    let (active, visible, remaining, saved) = {
        let Ok(mut store) = state.store.lock() else {
            return;
        };
        let visible = store.current.as_ref() == Some(&turn.conversation);
        let active = mobile_store::settle(
            &mut store,
            turn,
            result.ok(),
            offline,
            aerie_core::now_unix(),
        );
        (
            active,
            visible,
            mobile_store::queued(&store),
            mobile_store::save(&state.data_dir, &store),
        )
    };
    window.set_chat_queued(i32::try_from(remaining).unwrap_or(i32::MAX));
    if active {
        window.set_chat_busy(false);
    }
    if active && visible {
        window.set_chat_message(message.into());
    }
    if let Err(error) = saved {
        window.set_chat_message(error.to_string().into());
    }
    if visible || active {
        paint_chat(&window, &state);
    }
    if active && success {
        pump_queue(weak.clone(), Arc::clone(&state));
    }
}

/// Draws the open conversation as transcript rows, outline, and filter state.
fn paint_chat(window: &AppWindow, state: &PhoneState) {
    let (messages, title, filter, outline_rows, outline_label) = {
        let Ok(mut store) = state.store.lock() else {
            return;
        };
        let messages = mobile_store::current_messages(&store);
        let title = mobile_store::current(&store)
            .map(|row| row.title.clone())
            .filter(|title| !title.is_empty())
            .unwrap_or_else(|| "Aerie".to_owned());
        if let Some(start) = store.filter
            && mobile_store::turn_range(&messages, start).is_none()
        {
            store.filter = None;
        }
        let filter = store.filter;
        let outline = mobile_store::outline(&messages);
        let outline_label = filter
            .and_then(|start| {
                outline
                    .iter()
                    .find(|entry| entry.index == start)
                    .map(|entry| entry.label.clone())
            })
            .unwrap_or_default();
        let outline_rows: Vec<ChatOutlineRow> = outline
            .iter()
            .map(|entry| ChatOutlineRow {
                label: entry.label.clone().into(),
                time: entry.time.clone().into(),
                index: i32::try_from(entry.index).unwrap_or(i32::MAX),
                selected: filter == Some(entry.index),
            })
            .collect();
        (messages, title, filter, outline_rows, outline_label)
    };
    let range = filter.and_then(|start| mobile_store::turn_range(&messages, start));
    let rows: Vec<ChatRow> = messages
        .iter()
        .enumerate()
        .filter(|(index, _)| range.is_none_or(|(start, end)| *index >= start && *index < end))
        .map(|(index, message)| {
            let mine = message.role == "user";
            ChatRow {
                role: if mine { "You" } else { "Aerie" }.into(),
                role_detail: "".into(),
                text: message.content.clone().into(),
                mine,
                step: false,
                header: false,
                group: -1,
                index: i32::try_from(index).unwrap_or(i32::MAX),
                sender: "".into(),
                thread: "".into(),
                open_thread: false,
                time: mobile_store::clock(message.created_at).into(),
                code: false,
                language: "".into(),
                link: false,
                link_url: "".into(),
                attached: false,
                block: -1,
                first: true,
                last: true,
            }
        })
        .collect();
    let retry = !window.get_chat_busy() && !messages.is_empty();
    window.set_chat_title(title.into());
    window.set_chat_rows(ModelRc::new(VecModel::from(rows)));
    window.set_chat_outline_rows(ModelRc::new(VecModel::from(outline_rows)));
    window.set_chat_filter_index(
        filter
            .and_then(|index| i32::try_from(index).ok())
            .unwrap_or(-1),
    );
    window.set_chat_filter_label(outline_label.into());
    window.set_chat_retry_available(retry);
}

/// The small platform bridge: Keychain is in `crate::secret`; the remaining iOS calls live in the
/// Swift target (`ios/Aerie/Platform.swift`). Other mobile builds refuse politely until their
/// platform code exists and is exercised.
mod platform {
    use std::path::PathBuf;

    /// The answer from a biometric prompt.
    pub enum Biometric {
        /// Not available on this device or simulator; continue without a prompt.
        Unavailable,
        /// The prompt succeeded or the device had no enrolled biometric.
        Ok,
        /// The person cancelled or the biometric did not match.
        Failed,
    }

    #[cfg(target_os = "ios")]
    mod ffi {
        use std::ffi::c_void;
        use std::os::raw::c_char;

        type UnlockFn = unsafe extern "C" fn(*const c_char) -> i32;
        type PickFn = unsafe extern "C" fn(*mut c_char, usize) -> i32;
        type CopyFn = unsafe extern "C" fn(*const c_char);

        // Darwin's RTLD_DEFAULT, which searches the main executable and loaded images. The Swift
        // helpers are compiled into the app target, not into Cargo's standalone dylib, so looking
        // them up at run time keeps `cargo build --target aarch64-apple-ios-sim` linkable while the
        // final app resolves them.
        const RTLD_DEFAULT: *mut c_void = (usize::MAX - 1) as *mut c_void;

        unsafe extern "C" {
            fn dlsym(handle: *mut c_void, symbol: *const c_char) -> *mut c_void;
        }

        fn resolve<T: Copy>(name: &[u8]) -> Option<T> {
            // SAFETY: the symbol name is a live NUL-terminated byte string for the call.
            let pointer = unsafe { dlsym(RTLD_DEFAULT, name.as_ptr().cast::<c_char>()) };
            if pointer.is_null() {
                return None;
            }
            // SAFETY: every resolved name is one of the C-callable function symbols below, and a
            // data/function pointer has the pointer's size.
            Some(unsafe { std::mem::transmute_copy(&pointer) })
        }

        pub(super) fn biometric_unlock(reason: &str) -> super::Biometric {
            let Some(unlock) = resolve::<UnlockFn>(b"aerie_ios_biometric_unlock\0") else {
                return super::Biometric::Unavailable;
            };
            let Ok(reason) = std::ffi::CString::new(reason) else {
                return super::Biometric::Unavailable;
            };
            // SAFETY: the reason is a live NUL-terminated string for the call. The Swift helper
            // blocks on a semaphore until LocalAuthentication answers, so call it from a worker.
            match unsafe { unlock(reason.as_ptr()) } {
                0 => super::Biometric::Ok,
                1 => super::Biometric::Unavailable,
                _ => super::Biometric::Failed,
            }
        }

        pub(super) fn pick_file() -> std::result::Result<Option<std::path::PathBuf>, String> {
            let Some(pick) = resolve::<PickFn>(b"aerie_ios_pick_file\0") else {
                return Err("the file picker is unavailable in this build".to_owned());
            };
            let mut buffer = vec![0_i8; 4096];
            // SAFETY: the buffer is writable for the length passed and stays alive across the call.
            let status = unsafe { pick(buffer.as_mut_ptr(), buffer.len()) };
            match status {
                0 => {
                    let bytes: Vec<u8> = buffer
                        .iter()
                        .take_while(|byte| **byte != 0)
                        .map(|byte| *byte as u8)
                        .collect();
                    let text = String::from_utf8(bytes)
                        .map_err(|_| "the picked file path is not text".to_owned())?;
                    if text.is_empty() {
                        Ok(None)
                    } else {
                        Ok(Some(std::path::PathBuf::from(text)))
                    }
                }
                1 => Ok(None),
                2 => Err("the file picker could not open".to_owned()),
                _ => Err("the file picker returned an unknown answer".to_owned()),
            }
        }

        pub(super) fn copy_text(text: &str) -> bool {
            let Some(copy) = resolve::<CopyFn>(b"aerie_ios_copy_text\0") else {
                return false;
            };
            let Ok(text) = std::ffi::CString::new(text) else {
                return false;
            };
            // SAFETY: `text` is a live NUL-terminated string for the call.
            unsafe { copy(text.as_ptr()) };
            true
        }
    }

    /// Asks the platform biometric API to unlock the client.
    pub fn biometric_unlock(reason: &str) -> Biometric {
        #[cfg(target_os = "ios")]
        {
            ffi::biometric_unlock(reason)
        }
        #[cfg(not(target_os = "ios"))]
        {
            let _ = reason;
            Biometric::Unavailable
        }
    }

    /// True when this build has a file picker in the UI.
    pub fn picker_available() -> bool {
        cfg!(target_os = "ios")
    }

    /// Opens the platform document picker and returns the copied file path, or `None` on cancel.
    pub fn pick_file() -> std::result::Result<Option<PathBuf>, String> {
        #[cfg(target_os = "ios")]
        {
            ffi::pick_file()
        }
        #[cfg(not(target_os = "ios"))]
        {
            Err("attachments are not available on this mobile build yet".to_owned())
        }
    }

    /// Puts text on the platform clipboard.
    pub fn copy_text(text: &str) -> bool {
        #[cfg(target_os = "ios")]
        {
            ffi::copy_text(text)
        }
        #[cfg(not(target_os = "ios"))]
        {
            let _ = text;
            false
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mobile_store_retry_survives_refusal_timeout_and_reconnect() {
        i_slint_backend_testing::init_no_event_loop();
        let window = AppWindow::new().unwrap();
        let dir = tempfile::tempdir().unwrap();
        let mut store = Store::default();
        let id = mobile_store::ensure_current(&mut store, 1);
        mobile_store::record_user(&mut store, &id, "A".into(), "A".into(), vec![], 1);
        mobile_store::record_assistant(&mut store, &id, "old".into(), 2);
        let state = Arc::new(PhoneState {
            data_dir: dir.path().to_owned(),
            config: Mutex::default(),
            store: Mutex::new(store),
            files: Mutex::default(),
        });
        wire_chat(&window, &state);
        for error in [
            AerieError::Invalid("refused".into()),
            AerieError::Storage(
                "the server did not answer within 30s while trying to read the response".into(),
            ),
            AerieError::Storage("connect: refused".into()),
        ] {
            window.invoke_chat_retry();
            let turn = dispatch_next(&window, &state).unwrap();
            assert_eq!(turn.sent, "A");
            window.set_chat_busy(true);
            let reload = || mobile_store::current_messages(&mobile_store::load(dir.path()));
            assert_eq!(reload()[1].content, "old");
            let offline = remote::is_offline(&error);
            finish_request(window.as_weak(), state.clone(), turn, Err(error));
            assert!(!window.get_chat_busy());
            assert_eq!(window.get_chat_queued(), i32::from(offline));
            assert_eq!(reload()[1].content, "old");
        }
        let replacement = dispatch_next(&window, &state).unwrap();
        finish_request(
            window.as_weak(),
            state.clone(),
            replacement,
            Ok("replacement".into()),
        );
        let restored = mobile_store::load(dir.path());
        let messages = mobile_store::current_messages(&restored);
        assert_eq!(messages.len(), 2);
        assert_eq!(messages[1].content, "replacement");
        assert!(dispatch_next(&window, &state).is_none());
        window.invoke_chat_retry();
        let old = dispatch_next(&window, &state).unwrap();
        window.set_chat_busy(true);
        window.invoke_chat_new();
        finish_request(window.as_weak(), state.clone(), old, Ok("detached".into()));
        assert_eq!(window.get_chat_rows().row_count(), 0);
        assert!(!window.get_chat_busy());
        let saved = mobile_store::load(dir.path());
        assert!(saved.current.is_none());
        assert_eq!(saved.conversations[0].messages[1].content, "detached");
        window.invoke_chat_search_chosen(id.into(), 0);
        assert_eq!(
            window.get_chat_rows().row_data(1).unwrap().text.as_str(),
            "detached"
        );
    }

    #[test]
    fn mobile_store_stop_then_restart_dispatches_only_b() {
        i_slint_backend_testing::init_no_event_loop();
        let window = AppWindow::new().unwrap();
        let dir = tempfile::tempdir().unwrap();
        let mut store = Store::default();
        let id = mobile_store::ensure_current(&mut store, 1);
        mobile_store::record_user(&mut store, &id, "A".into(), "A".into(), vec![], 1);
        mobile_store::enqueue(&mut store, &id, "A".into(), 1);
        let a = mobile_store::dispatch(&mut store, dir.path())
            .unwrap()
            .unwrap();
        let state = Arc::new(PhoneState {
            data_dir: dir.path().to_owned(),
            config: Mutex::default(),
            store: Mutex::new(store),
            files: Mutex::default(),
        });
        wire_chat(&window, &state);
        window.set_chat_busy(true);
        window.invoke_chat_stop();
        assert!(!window.get_chat_busy());
        assert!(!mobile_store::settle(
            &mut state.store.lock().unwrap(),
            a,
            Some("late".into()),
            false,
            2
        ));
        let mut restored = mobile_store::load(dir.path());
        mobile_store::record_user(&mut restored, &id, "B".into(), "B".into(), vec![], 3);
        mobile_store::enqueue(&mut restored, &id, "B".into(), 3);
        let b = mobile_store::dispatch(&mut restored, dir.path())
            .unwrap()
            .unwrap();
        assert_eq!(b.sent, "B");
        assert_eq!(mobile_store::queued(&restored), 0);
    }
}
