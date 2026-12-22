//! The phone client's wiring: a remote hub connection, settings, and chat.
//!
//! Desktop wiring talks to its embedded hub over the loopback `/window/` prefix. A phone has no
//! loopback hub, so this module binds the same Slint window to a remote hub's bearer-key API:
//! settings saves the address and key, and chat sends the transcript to `/v1/chat/completions`.
//! Everything that changes a Slint property happens on the event loop through
//! `invoke_from_event_loop`; network calls run on short-lived threads.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use aerie_core::AerieError;
use slint::{ComponentHandle as _, ModelRc, VecModel};

use crate::remote::{self, Message, RemoteConfig};
use crate::{AppWindow, BotRow, ChatRow};

/// Shared state behind the phone window's callbacks.
struct PhoneState {
    data_dir: PathBuf,
    config: Mutex<Option<RemoteConfig>>,
    messages: Mutex<Vec<Message>>,
    generation: Mutex<u64>,
}

/// Binds the phone window's callbacks and restores the saved hub connection.
pub fn wire(window: &AppWindow) {
    let data_dir = remote::default_data_dir();
    let _ = std::fs::create_dir_all(&data_dir);
    let state = Arc::new(PhoneState {
        data_dir,
        config: Mutex::new(None),
        messages: Mutex::new(Vec::new()),
        generation: Mutex::new(0),
    });

    initial_paint(window);
    let saved = remote::load_config(&state.data_dir);
    if let Some(config) = saved.clone() {
        window.set_hub_address(config.address.clone().into());
        window.set_hub_key_stored(true);
        window.set_status_line("Connecting to the hub…".into());
        if let Ok(mut slot) = state.config.lock() {
            *slot = Some(config.clone());
        }
        verify(window.as_weak(), Arc::clone(&state), config, false);
    } else {
        window.set_status_line("No hub configured".into());
        window.set_status_detail("Enter a hub address and API key in Settings → Hub.".into());
        window.set_chat_message("Connect to a hub to start a conversation.".into());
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
    window.set_chat_retry_available(false);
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

/// Runs one future on a temporary Tokio runtime, returning a string when the runtime cannot start.
fn block_on<F: std::future::Future>(future: F) -> Result<F::Output, String> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|error| format!("the network runtime could not start: {error}"))?;
    Ok(runtime.block_on(future))
}

/// Checks one saved or newly typed connection, then paints the result.
fn verify(
    weak: slint::Weak<AppWindow>,
    state: Arc<PhoneState>,
    config: RemoteConfig,
    persist: bool,
) {
    let Some(window) = weak.upgrade() else {
        return;
    };
    window.set_hub_busy(true);
    window.set_hub_message("Connecting…".into());
    window.set_status_line("Connecting to the hub…".into());
    let address = config.address.clone();
    std::thread::spawn(move || {
        let result = match block_on(remote::models(&config)) {
            Ok(answer) => answer,
            Err(error) => Err(AerieError::Storage(error)),
        };
        let _ = slint::invoke_from_event_loop(move || {
            let Some(window) = weak.upgrade() else {
                return;
            };
            window.set_hub_busy(false);
            match result {
                Ok(models) => {
                    let mut save_note = String::new();
                    if persist && let Err(error) = remote::save_config(&state.data_dir, &config) {
                        save_note = format!(" (the connection was not saved: {})", error.message());
                    }
                    if let Ok(mut slot) = state.config.lock() {
                        *slot = Some(config.clone());
                    }
                    window.set_hub_address(config.address.clone().into());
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
                }
                Err(error) => {
                    window.set_status_line("Hub unreachable".into());
                    window.set_status_detail(error.message().into());
                    window
                        .set_hub_message(format!("Could not connect: {}", error.message()).into());
                    window.set_chat_message(format!("Hub unreachable: {}", error.message()).into());
                    if !persist || window.get_hub_address().as_str() != address {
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
            window.set_settings_open(true);
        }
    });
    window.on_hub_connect({
        let weak = window.as_weak();
        let state = Arc::clone(state);
        move |address, api_key| {
            let Some(window) = weak.upgrade() else {
                return;
            };
            if window.get_hub_busy() {
                return;
            }
            let address = address.trim().to_owned();
            let typed_key = api_key.trim().to_owned();
            let saved_key = state
                .config
                .lock()
                .ok()
                .and_then(|slot| slot.clone())
                .map(|config| config.api_key)
                .unwrap_or_default();
            let api_key = if typed_key.is_empty() {
                saved_key
            } else {
                typed_key
            };
            let config = RemoteConfig { address, api_key };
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

/// Wires the phone's chat callbacks to the remote hub.
fn wire_chat(window: &AppWindow, state: &Arc<PhoneState>) {
    window.on_chat_send({
        let weak = window.as_weak();
        let state = Arc::clone(state);
        move |prompt| {
            let Some(window) = weak.upgrade() else {
                return;
            };
            begin_turn(&window, &state, Some(prompt.to_string()));
        }
    });
    window.on_chat_retry({
        let weak = window.as_weak();
        let state = Arc::clone(state);
        move || {
            let Some(window) = weak.upgrade() else {
                return;
            };
            begin_turn(&window, &state, None);
        }
    });
    window.on_chat_new({
        let weak = window.as_weak();
        let state = Arc::clone(state);
        move || {
            let Some(window) = weak.upgrade() else {
                return;
            };
            if let Ok(mut generation) = state.generation.lock() {
                *generation = generation.wrapping_add(1);
            }
            if let Ok(mut messages) = state.messages.lock() {
                messages.clear();
            }
            window.set_chat_busy(false);
            window.set_chat_elapsed(0);
            window.set_chat_title("Aerie".into());
            window.set_chat_message("".into());
            window.set_chat_file_message("".into());
            window.set_chat_files(ModelRc::new(VecModel::from(
                Vec::<crate::AttachedFile>::new(),
            )));
            window.set_chat_retry_available(false);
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
            if let Ok(mut generation) = state.generation.lock() {
                *generation = generation.wrapping_add(1);
            }
            window.set_chat_busy(false);
            window.set_chat_retry_available(false);
            window.set_chat_message(
                "Stopped waiting for the hub. The request may still finish on the hub.".into(),
            );
        }
    });
    window.on_chat_attach({
        let weak = window.as_weak();
        move || {
            if let Some(window) = weak.upgrade() {
                window.set_chat_file_message(
                    "Attachments are not available on the mobile client yet.".into(),
                );
            }
        }
    });
    window.on_chat_attach_path({
        let weak = window.as_weak();
        move |_| {
            if let Some(window) = weak.upgrade() {
                window.set_chat_file_message(
                    "Attachments are not available on the mobile client yet.".into(),
                );
            }
        }
    });
    window.on_chat_quote({
        let weak = window.as_weak();
        let state = Arc::clone(state);
        move |index| {
            let Some(window) = weak.upgrade() else {
                return;
            };
            let messages = match state.messages.lock() {
                Ok(messages) => messages.clone(),
                Err(poisoned) => poisoned.into_inner().clone(),
            };
            if let Some(message) = usize::try_from(index)
                .ok()
                .and_then(|index| messages.get(index))
            {
                window.set_chat_prompt(message.content.clone().into());
            }
        }
    });
    window.on_chat_copy({
        let weak = window.as_weak();
        move |_index| {
            if let Some(window) = weak.upgrade() {
                window.set_chat_action_message(
                    "Copy is not available on the mobile client yet.".into(),
                );
            }
        }
    });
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
    window.on_chat_history_toggle({
        let weak = window.as_weak();
        move || {
            if let Some(window) = weak.upgrade() {
                let open = !window.get_chat_history_open();
                window.set_chat_history_open(open);
                window.set_chat_history_rows(ModelRc::new(VecModel::from(
                    Vec::<crate::ConversationRow>::new(),
                )));
                window.set_chat_history_message(if open {
                    "Conversation history is stored on the hub; this phone client keeps the current conversation in memory.".into()
                } else {
                    "".into()
                });
            }
        }
    });
}

/// Starts one remote turn, either with a new prompt or by retrying the last question.
fn begin_turn(window: &AppWindow, state: &Arc<PhoneState>, prompt: Option<String>) {
    if window.get_chat_busy() {
        return;
    }
    let config = match state.config.lock() {
        Ok(slot) => slot.clone(),
        Err(poisoned) => poisoned.into_inner().clone(),
    };
    let Some(config) = config else {
        window.set_chat_message("Connect to a hub first in Settings → Hub.".into());
        window.set_settings_section(0);
        window.set_settings_open(true);
        return;
    };
    let mut messages = match state.messages.lock() {
        Ok(messages) => messages,
        Err(poisoned) => poisoned.into_inner(),
    };
    if let Some(prompt) = prompt {
        let prompt = prompt.trim().to_owned();
        if prompt.is_empty() {
            return;
        }
        let first = messages.is_empty();
        messages.push(Message {
            role: "user".into(),
            content: prompt.clone(),
        });
        if first {
            let line = prompt.lines().next().unwrap_or("").trim();
            let mut title: String = line.chars().take(48).collect();
            if line.chars().count() > 48 {
                title.push('…');
            }
            if !title.is_empty() {
                window.set_chat_title(title.into());
            }
        }
    } else {
        if messages
            .last()
            .is_some_and(|message| message.role == "assistant")
        {
            messages.pop();
        }
        if messages.last().is_none_or(|message| message.role != "user") {
            return;
        }
    }
    let snapshot = messages.clone();
    drop(messages);
    let generation = match state.generation.lock() {
        Ok(mut generation) => {
            *generation = generation.wrapping_add(1);
            *generation
        }
        Err(poisoned) => {
            let mut generation = poisoned.into_inner();
            *generation = generation.wrapping_add(1);
            *generation
        }
    };
    window.set_chat_prompt("".into());
    window.set_chat_message("".into());
    window.set_chat_file_message("".into());
    window.set_chat_busy(true);
    window.set_chat_elapsed(0);
    window.set_chat_retry_available(false);
    paint_chat(window, state);
    let weak = window.as_weak();
    let state = Arc::clone(state);
    std::thread::spawn(move || {
        let result = match block_on(remote::chat(&config, &snapshot)) {
            Ok(answer) => answer,
            Err(error) => Err(AerieError::Storage(error)),
        };
        let _ = slint::invoke_from_event_loop(move || {
            let Some(window) = weak.upgrade() else {
                return;
            };
            let current = match state.generation.lock() {
                Ok(generation) => *generation,
                Err(poisoned) => *poisoned.into_inner(),
            };
            if current != generation {
                return;
            }
            window.set_chat_busy(false);
            match result {
                Ok(reply) => {
                    if let Ok(mut messages) = state.messages.lock() {
                        messages.push(Message {
                            role: "assistant".into(),
                            content: reply,
                        });
                    }
                    window.set_chat_message("".into());
                    window.set_chat_retry_available(true);
                    paint_chat(&window, &state);
                }
                Err(error) => {
                    window.set_chat_message(
                        format!("The hub could not answer: {}", error.message()).into(),
                    );
                    paint_chat(&window, &state);
                }
            }
        });
    });
}

/// Draws the in-memory remote conversation as transcript rows.
fn paint_chat(window: &AppWindow, state: &PhoneState) {
    let messages = match state.messages.lock() {
        Ok(messages) => messages.clone(),
        Err(poisoned) => poisoned.into_inner().clone(),
    };
    let rows: Vec<ChatRow> = messages
        .iter()
        .enumerate()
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
                time: "".into(),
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
    let retry = messages
        .last()
        .is_some_and(|message| message.role == "assistant");
    window.set_chat_rows(ModelRc::new(VecModel::from(rows)));
    window.set_chat_retry_available(retry);
}
