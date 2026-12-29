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
pub mod agent;
#[cfg(not(any(target_os = "android", target_os = "ios")))]
pub mod attach;
#[cfg(not(any(target_os = "android", target_os = "ios")))]
mod commands;
#[cfg(not(any(target_os = "android", target_os = "ios")))]
mod composer;
#[cfg(not(any(target_os = "android", target_os = "ios")))]
pub mod conversation;
#[cfg(all(feature = "gl-orbit", target_os = "linux"))]
mod gl_orbit;
#[cfg(not(any(target_os = "android", target_os = "ios")))]
pub mod hub;
#[cfg(not(any(target_os = "android", target_os = "ios")))]
mod hub_dashboard;
#[cfg(not(any(target_os = "android", target_os = "ios")))]
pub mod hub_view;
pub mod icon;
#[cfg(not(any(target_os = "android", target_os = "ios")))]
pub mod machine;
#[cfg(any(test, target_os = "android", target_os = "ios"))]
#[cfg_attr(test, allow(dead_code))]
mod mobile;
#[cfg(any(test, target_os = "android", target_os = "ios"))]
#[cfg_attr(test, allow(dead_code))]
mod mobile_store;
#[cfg(not(any(target_os = "android", target_os = "ios")))]
pub mod notify;
#[cfg(not(any(target_os = "android", target_os = "ios")))]
pub mod qr;
#[cfg(not(any(target_os = "android", target_os = "ios")))]
mod quick;
pub mod remote;
pub(crate) mod secret;
#[cfg(not(any(target_os = "android", target_os = "ios")))]
pub mod surfaces;
#[cfg(not(any(target_os = "android", target_os = "ios")))]
pub mod thread;
#[cfg(not(any(target_os = "android", target_os = "ios")))]
pub mod transcript;
#[cfg(not(any(target_os = "android", target_os = "ios")))]
pub mod watch;
#[cfg(not(any(target_os = "android", target_os = "ios")))]
mod zoom;

#[cfg(not(any(target_os = "android", target_os = "ios")))]
use slint::Model;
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
    /// The loopback address the **agent** listener answers on, or empty before it binds.
    ///
    /// Shared for the same reason: the port is bound on the hub's thread, and the supervisor reads it
    /// from the event loop.
    agent_address: Arc<Mutex<String>>,
    /// True once the window preferences have been read for this launch.
    preferences_loaded: bool,
}

/// One step of the run trace: what the hub recorded, in the order it happened.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
#[derive(Clone, Debug)]
struct TraceStep {
    /// The trace event or audit row identifier. Zero for the rows the window adds itself (the
    /// prompt and the answer), because those are not hub rows.
    id: i64,
    label: String,
    detail: String,
    state: String,
}

/// The label and detail a finished tool row carries, shared by the audit fallback and the run trace.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn tool_trace_step(id: i64, tool: &str, decision: &str, risk: &str) -> TraceStep {
    let detail = if risk.is_empty() {
        decision.to_owned()
    } else {
        format!("{decision} · {risk}")
    };
    TraceStep {
        id,
        label: if tool.is_empty() {
            "tool".to_owned()
        } else {
            tool.to_owned()
        },
        detail,
        state: if decision == "refused" {
            "refused".to_owned()
        } else {
            "done".to_owned()
        },
    }
}

/// Turns one audit row into a trace step, or `None` when it is not a tool call.
///
/// The trace draws only what the hub recorded. The risk and decision are kept as words so a refused
/// call is legible without colour, and the label falls back to the tool placeholder when the tool
/// name is missing rather than drawing an empty row.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn trace_step(event: &hub::AuditEvent) -> Option<TraceStep> {
    if event.action != "tool.call" {
        return None;
    }
    let tool = event.detail["tool"]
        .as_str()
        .filter(|tool| !tool.is_empty())
        .unwrap_or("tool");
    let decision = event.detail["decision"].as_str().unwrap_or_default();
    let risk = event.detail["risk"].as_str().unwrap_or_default();
    Some(tool_trace_step(event.id, tool, decision, risk))
}

/// Turns one typed run event into a trace row.
///
/// Tool events use the same words and colours the audit-backed trace used. A `model.delta` keeps
/// the bounded text the hub emitted; nothing is invented for an event without text.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn trace_step_from_event(event: &hub::TraceEvent) -> Option<TraceStep> {
    let id = i64::try_from(event.id).unwrap_or(i64::MAX);
    let actor = if event.actor.is_empty() {
        "Aerie".to_owned()
    } else {
        event.actor.clone()
    };
    let state = if event.state == "running" || event.state.is_empty() {
        "live".to_owned()
    } else {
        event.state.clone()
    };
    match event.kind.as_str() {
        "run.started" => Some(TraceStep {
            id,
            label: actor,
            detail: "run started".to_owned(),
            state,
        }),
        "model.asked" => Some(TraceStep {
            id,
            label: actor,
            detail: "asking the model".to_owned(),
            state,
        }),
        "model.delta" => Some(TraceStep {
            id,
            label: actor,
            detail: event.text.clone(),
            state,
        }),
        "tool.started" => Some(TraceStep {
            id,
            label: if event.tool.is_empty() {
                "tool".to_owned()
            } else {
                event.tool.clone()
            },
            detail: event.action.clone(),
            state: "live".to_owned(),
        }),
        "tool.finished" => Some(tool_trace_step(
            id,
            &event.tool,
            &event.decision,
            &event.risk,
        )),
        "run.finished" => Some(TraceStep {
            id,
            label: actor,
            detail: "reply received".to_owned(),
            state: "done".to_owned(),
        }),
        "run.failed" => Some(TraceStep {
            id,
            label: actor,
            detail: "the reply did not arrive".to_owned(),
            state: "failed".to_owned(),
        }),
        "run.cancelled" => Some(TraceStep {
            id,
            label: actor,
            detail: "stopped by you".to_owned(),
            state: "cancelled".to_owned(),
        }),
        _ => None,
    }
}

/// The replay rows up to `cursor`: the stored event list stepped through one event at a time.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn replay_steps(events: &[hub::TraceEvent], cursor: usize) -> Vec<TraceStep> {
    let Some(last) = events.len().checked_sub(1) else {
        return Vec::new();
    };
    events
        .iter()
        .take(cursor.min(last) + 1)
        .filter_map(trace_step_from_event)
        .collect()
}

/// What the hub view remembers between opens: which mode it is in, where the camera points, and
/// which node is selected.
///
/// The inspector has its own selection. Only Open conversation changes the chat target.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
#[derive(Clone, Debug)]
struct HubState {
    dashboard: hub_dashboard::Dashboard,
    /// `2d` or `3d`. The map is the default.
    mode: String,
    /// The orbit camera, kept across mode switches only while the view is open.
    camera: hub_view::Camera,
    /// The node identifier the inspector shows, so a rebuilt model keeps the same selection.
    selected: String,
    /// Motion is on unless the person turns it off.
    motion: bool,
    /// True while the map is on screen. The dot read runs only then and stops when it closes.
    open: bool,
    /// Recent messages, as the mailbox read last answered them. The map draws dots from these; the
    /// body is never used here.
    recent: Vec<hub::MessageInfo>,
    /// Time at the start of the current animation interval. Camera updates reuse this base.
    dots_at: i64,
    /// Bumped when the traffic snapshot changes.
    dots_revision: i64,
    /// Bumped on each open, so a poller from an earlier open stops instead of racing a new one.
    open_generation: i64,
}

#[cfg(not(any(target_os = "android", target_os = "ios")))]
impl Default for HubState {
    fn default() -> Self {
        Self {
            dashboard: hub_dashboard::Dashboard::default(),
            mode: "2d".to_owned(),
            camera: hub_view::Camera::for_mode("2d"),
            selected: String::new(),
            motion: true,
            open: false,
            recent: Vec::new(),
            dots_at: 0,
            dots_revision: 0,
            open_generation: 0,
        }
    }
}

/// The last request one transcript sent, kept for a retry.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
#[derive(Clone, Debug, Default)]
struct LastRequest {
    /// The words the person typed, without the attachment note the transcript shows.
    text: String,
    /// The files the message carried, with their contents. They are not re-read from disk: a file
    /// that changed since the first attempt would make the retry answer a different question.
    files: Vec<attach::Attachment>,
}

/// A paused turn the window is watching for an access decision.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
#[derive(Clone, Debug)]
struct PendingResume {
    /// The transcript the paused answer belongs to.
    key: String,
    /// The paused answer itself, so a conversation that moved on is not retried.
    reply: String,
    /// The access request the owner answers.
    request: String,
    /// The account asked.
    target: String,
    /// The provider that was refused.
    provider: String,
}

/// What the window holds between clicks: the bots it lists, the one the conversation is held with,
/// the files the composer carries, and the models the picker offers.
///
/// It is one lock because it is one screen: a bot chosen halfway through a list update, or a file
/// attached while a send is composing, is the kind of half-state a set of separate flags produces.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
#[derive(Clone, Debug, Default)]
struct Workspace {
    composer: composer::State,
    /// The bots, as the hub has them.
    bots: Vec<hub::BotInfo>,
    /// Which one the conversation is held with.
    selected: usize,
    /// The files the next message carries.
    files: Vec<attach::Attachment>,
    /// The models the picker offers. Index 0 is always "Auto".
    models: Vec<String>,
    /// What the picker knows about those models: prices, the chosen one, and a suggestion.
    fit: Option<hub::ModelFit>,
    /// The suggestion the window is showing, kept so a click answers the one that was drawn.
    suggestion: Option<hub::Suggestion>,
    /// One conversation per bot and conversation, keyed by
    /// [`conversation::key`]. A persona with a different instruction set is a
    /// different conversation, and so is a second conversation with the same
    /// persona: switching to look at another one must not send the first one's
    /// turns to the second.
    histories: std::collections::BTreeMap<String, Vec<hub::ChatMessage>>,
    /// The last request each transcript sent: the words the person typed and the files the composer
    /// carried, before the attachment note was folded in. A retry asks exactly what was asked, so a
    /// file is not silently dropped from the second attempt.
    last_requests: std::collections::BTreeMap<String, LastRequest>,
    /// The turn waiting on an access request, when one paused for a missing grant.
    resume: Option<PendingResume>,
    /// The stored conversation the window is in, per bot name. Empty or absent
    /// means the transcript has not been stored yet.
    current: std::collections::BTreeMap<String, String>,
    /// The stored title of each conversation, so the header can name it and a
    /// first question that renames it can be shown without a second read.
    titles: std::collections::BTreeMap<String, String>,
    /// Which folded groups of calls are open, and which single steps are shown whole. Both are the
    /// window's own state: the hub has no opinion about what a person has clicked.
    open_groups: std::collections::BTreeSet<usize>,
    open_steps: std::collections::BTreeSet<usize>,
    /// The conversation those two sets belong to. Switching bots forgets them, because a group index
    /// means a different run of calls in a different conversation.
    shown: String,
    /// The last run, drawn from the hub's run events. `trace_running` is the poller's switch; the
    /// baseline is the highest row that existed before the prompt, so an older call is never shown
    /// as part of this turn.
    trace: Vec<TraceStep>,
    trace_running: bool,
    /// The audit row baseline used only when `/window/trace` is unavailable.
    trace_baseline: i64,
    /// The highest typed trace event id already applied.
    trace_since: u64,
    /// The run the poller is following, so another run's events are not mixed in.
    trace_run: String,
    /// The event list of the last run, stored here for the read-only replay control.
    trace_events: Vec<hub::TraceEvent>,
    /// The events the Replay controls are stepping through: a copy of the last run's list or the
    /// stored events of an older run chosen from the run-history picker.
    trace_replay_events: Vec<hub::TraceEvent>,
    /// The answer text streamed so far for the live run/answer line.
    trace_live_answer: String,
    /// The replay cursor into `trace_replay_events`, or `None` when replay is not open.
    trace_replay: Option<usize>,
    /// True while the typed trace feed is available; false uses the audit fallback.
    trace_from_events: bool,
    trace_message: String,
    /// The manager's usage read for the hub map, when the dashboard is enabled. `None` means the
    /// cost overlay is off or the read failed; the map still draws.
    hub_usage: Option<hub::UsageOverview>,
    /// The installation's usage profile, which says which surfaces the window draws (§7.15).
    profile: hub::ProfileInfo,
    /// The routines the panel last listed, so Edit can prefill the form from the same row.
    routines: Vec<hub::RoutineInfo>,
    /// The selected squad's bots, and the squads a person can pick. With squads off this is the
    /// hidden answer and the column draws every bot, which is the solo product.
    squad: hub::SquadInfo,
    /// The lab: the resources, their locks, and what the profile says about the surface. With the
    /// toggle off this is the hidden answer and the panel draws one sentence.
    lab: hub::LabInfo,
    /// The lab resource whose recorded snapshots the panel is showing, or empty.
    lab_selected: String,
    /// The shared workspace as the hub last answered it.
    shared: hub::WorkspaceInfo,
    /// Which file the person selected, and which version. Empty and zero mean "the first file,
    /// newest version" — the choice the hub makes, kept here so a redraw asks for the same one.
    shared_path: String,
    shared_version: i64,
    /// The hub view's own state: the mode, the camera, and the selected node.
    hub: HubState,
    /// The optional offscreen GL frame's worker. `None` until the person asks for it; the field
    /// does not exist in a build without the feature.
    #[cfg(all(feature = "gl-orbit", target_os = "linux"))]
    gl: Option<gl_orbit::GlOrbit>,
    /// The last recent-mailbox read, for the Messages tab. It is recent traffic rather than one
    /// mailbox so a thread with two bots reads in both directions.
    mailbox: Vec<hub::MessageInfo>,
    /// The thread the Messages tab is showing. Empty means the newest thread.
    mailbox_thread: String,
    /// Whether the active long mailbox thread is expanded in place. Short threads stay open.
    mailbox_expanded: bool,
    /// The thread the expansion flag belongs to, so changing threads starts from the real default.
    mailbox_expanded_thread: String,
    /// The user turn the transcript is filtered to, or `None` for the whole conversation.
    chat_filter: Option<usize>,
    /// The last conversation-search request, so an older answer cannot overwrite a newer one.
    search_generation: i64,
    open_generation: u64,
}

/// The size of the desktop window.
const DESKTOP_SIZE: (f32, f32) = (1180.0, 800.0);

/// The size of the phone preview, which is a common phone in portrait.
const PHONE_PREVIEW_SIZE: (f32, f32) = (400.0, 840.0);

/// The first entry of the model picker: a name that is not a model, but an instruction to choose.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
const AUTO_LABEL: &str = "Auto";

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
    match std::env::var("AERIE_UI_PREVIEW").ok().as_deref() {
        Some("phone") => Some(PHONE_PREVIEW_SIZE),
        Some(size) => parse_preview_size(size),
        None if cfg!(any(target_os = "android", target_os = "ios")) => None,
        None => Some(DESKTOP_SIZE),
    }
}

/// Parses a preview size such as `720x800`, so the walkthrough can prove the compact and wide
/// layouts without a window manager. A malformed size falls back to the desktop size.
fn parse_preview_size(text: &str) -> Option<(f32, f32)> {
    let (width, height) = text.trim().split_once('x')?;
    let width: f32 = width.trim().parse().ok()?;
    let height: f32 = height.trim().parse().ok()?;
    if (320.0..=4096.0).contains(&width) && (320.0..=4096.0).contains(&height) {
        Some((width, height))
    } else {
        None
    }
}

/// Creates the window and runs it until the person closes it.
pub fn run() -> Result<(), slint::PlatformError> {
    let window = AppWindow::new()?;
    // Mobile platforms own the frame; the desktop draws its own title bar.
    #[cfg(any(target_os = "android", target_os = "ios"))]
    window.set_window_controls(false);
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
        let workspace = Arc::new(Mutex::new(Workspace::default()));
        window.set_picker_available(attach::picker_usable());
        // The mark and the chips are the window's own: no hub, no store, nothing to wait for.
        paint_marks(&window);
        start_own_hub(&window, &data_dir, &address, &workspace);
        wire_setup(&window, &data_dir, &address, &workspace);
        wire_chat(&window, &address, &workspace);
        wire_threads(&window, &address, &workspace);
        wire_workspace(&window, &data_dir, &address, &workspace, &providers);
        wire_ui_preferences(&window, &address);
        wire_profile(&window, &address, &workspace);
        wire_squad(&window, &address, &workspace);
        wire_message_groups(&window, &address, &workspace);
        wire_lab(&window, &address, &workspace);
        wire_board_handoffs(&window, &address, &workspace);
        wire_shared_workspace(&window, &address, &workspace);
        wire_settings(&window, &address, &providers);
        wire_management(&window, &address);
        wire_limits(&window, &address);
        // The hub view is a projection of the same data, so it is wired beside the surfaces it reads.
        let _hub_timer = wire_hub(&window, &address, &workspace);
        // Manage is read-only and exists only while the manager dashboard switch is on.
        let _manage_timer = wire_manage(&window, &address, &workspace);
        // The name is the one the hub stores, so the tray and the title cannot disagree.
        //
        // A session with no tray host is a normal session, so the answer is logged and nothing
        // depends on it.
        if !notify::start(&window.get_app_name()) {
            tracing::debug!("this session has no tray icon");
        }
        wire_watch(&address);
        // An agent against this hub, so a tool call has a machine to run on. It starts here and runs
        // for the life of the window: it enrols once and then keeps a session open, and the footer
        // says which of those it is doing.
        //
        // The timer is what makes the footer follow a process that is not this one: the agent is a
        // child, its state changes without the window doing anything, and a line that only moved
        // when a person clicked something would be a line that lied.
        commands::wire(&window);
        let _quick = quick::install(&window, &workspace, data_dir.join("quick-shortcut"));
        window_zoom::install(&window, data_dir.join("zoom-percent"));
        let local = start_local_agent(&window, &data_dir, &address);
        let privileges = start_privilege_watch(&window, &address, &workspace);
        let outcome = window.run();
        // The agent is a child of this process, so the window closing is what ends it. A session left
        // behind would keep dialling a hub that is going away.
        drop(privileges);
        local.stop();
        outcome
    }
    #[cfg(any(target_os = "android", target_os = "ios"))]
    {
        let _size_sync = follow_platform_window_size(&window);
        mobile::wire(&window);
        window.run()
    }
}

/// Native event wiring for the desktop window. Leave normal scrolling and editing to Slint.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
mod window_zoom {
    use slint::platform::WindowEvent as SlintEvent;
    use slint::winit_030::{
        EventResult, WinitWindowAccessor,
        winit::{
            event::{ElementState, WindowEvent},
            keyboard::{Key, ModifiersState},
        },
    };

    use super::zoom::{DEFAULT, bounded, key_zoom, load, wheel_zoom};
    fn apply(window: &slint::Window, base: f32, percent: i32) {
        let scale_factor = base * (percent as f32 / 100.0);
        let size = window.size().to_logical(scale_factor);
        window.dispatch_event(SlintEvent::ScaleFactorChanged { scale_factor });
        window.dispatch_event(SlintEvent::Resized { size });
        window.request_redraw();
    }

    fn shortcut(
        event: &WindowEvent,
        modifiers: ModifiersState,
        percent: i32,
        remainder: &mut f64,
    ) -> Option<i32> {
        match event {
            WindowEvent::KeyboardInput { event, .. }
                if modifiers.control_key()
                    && !modifiers.alt_key()
                    && event.state == ElementState::Pressed =>
            {
                match &event.logical_key {
                    Key::Character(key) => key_zoom(key.as_str(), percent),
                    _ => None,
                }
            }
            WindowEvent::MouseWheel { delta, .. } if modifiers.alt_key() => {
                Some(percent + wheel_zoom(delta, remainder))
            }
            _ => None,
        }
    }

    pub(super) fn install(app: &super::AppWindow, path: std::path::PathBuf) {
        use slint::ComponentHandle as _;
        let weak = app.as_weak();
        let window = app.window();
        let mut percent = load(&path);
        let mut base = None;
        let mut modifiers = ModifiersState::empty();
        let mut remainder = 0.0;
        window.on_winit_window_event(move |window, event| {
            if let Some(w) = weak.upgrade() {
                if let WindowEvent::DroppedFile(path) = event
                    && super::commands::chat_visible(&w) {
                    if let Some(path) = path.to_str() {
                        w.invoke_chat_attach_path(path.into());
                    } else {
                        w.set_chat_file_message("Select a file with a UTF-8 path.".into());
                    }
                    return EventResult::PreventDefault;
                }
                if let WindowEvent::KeyboardInput {event, ..} = event
                    && event.state == ElementState::Pressed && !event.repeat
                    && !modifiers.alt_key() && !modifiers.shift_key()
                    && (if cfg!(target_os="macos") {modifiers.super_key()} else {modifiers.control_key()})
                    && matches!(&event.logical_key, Key::Character(key) if key.eq_ignore_ascii_case("k"))
                    && super::commands::available(&w) {
                    w.invoke_command_toggle();
                    return EventResult::PreventDefault;
                }
            }
            let next = match event {
                WindowEvent::ModifiersChanged(state) => {
                    modifiers = state.state();
                    remainder = 0.0;
                    None
                }
                WindowEvent::Focused(false) => {
                    modifiers = ModifiersState::empty();
                    remainder = 0.0;
                    None
                }
                WindowEvent::RedrawRequested if base.is_none() => {
                    base = Some(window.scale_factor());
                    if percent != DEFAULT {
                        apply(window, window.scale_factor(), percent);
                    }
                    None
                }
                WindowEvent::ScaleFactorChanged { scale_factor, .. }
                    if std::env::var_os("SLINT_SCALE_FACTOR").is_none() =>
                {
                    base = Some(*scale_factor as f32);
                    if percent != DEFAULT {
                        apply(window, *scale_factor as f32, percent);
                        return EventResult::PreventDefault;
                    }
                    None
                }
                _ => shortcut(event, modifiers, percent, &mut remainder),
            };
            let Some(next) = next else {
                return EventResult::Propagate;
            };
            let next = bounded(next);
            if next != percent {
                percent = next;
                apply(
                    window,
                    *base.get_or_insert_with(|| window.scale_factor()),
                    percent,
                );
                if let Err(error) = std::fs::write(&path, percent.to_string()) {
                    tracing::warn!(%error, "could not save window zoom");
                }
            }
            EventResult::PreventDefault
        });
    }
}

/// Keeps the layout width and height in step with the platform-owned window on a phone.
///
/// On iOS and Android the window is created at the screen's size, not at the Slint component's
/// preferred size. The root `width` and `height` bindings in `app.slint` start at the desktop
/// default, so without this the compact layout never starts on a phone. The timer reads the
/// window's logical size and updates the two properties the root is bound to; it stops with the
/// window when the event loop ends.
#[cfg(any(target_os = "android", target_os = "ios"))]
fn follow_platform_window_size(window: &AppWindow) -> std::rc::Rc<slint::Timer> {
    let timer = std::rc::Rc::new(slint::Timer::default());
    let weak = window.as_weak();
    timer.start(
        slint::TimerMode::Repeated,
        std::time::Duration::from_millis(50),
        move || {
            let Some(window) = weak.upgrade() else {
                return;
            };
            let physical = window.window().size();
            let scale = window.window().scale_factor().max(1.0);
            let width = physical.width as f32 / scale;
            let height = physical.height as f32 / scale;
            if width < 320.0 || height < 320.0 {
                return;
            }
            if (window.get_window_width() - width).abs() > 0.5 {
                window.set_window_width(width);
            }
            if (window.get_window_height() - height).abs() > 0.5 {
                window.set_window_height(height);
            }
        },
    );
    timer
}

/// Starts the timer that watches for privilege requests.
///
/// The turn runs in the hub: a call is held there and its card appears here, with nothing happening in
/// the window. So the window asks, twice a second, and stops asking when the hub is not there. The
/// timer is returned because a Slint timer stops when it is dropped.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn start_privilege_watch(
    window: &AppWindow,
    slot: &Arc<Mutex<Embedded>>,
    workspace: &Arc<Mutex<Workspace>>,
) -> std::rc::Rc<slint::Timer> {
    let timer = std::rc::Rc::new(slint::Timer::default());
    {
        let weak = window.as_weak();
        let slot = Arc::clone(slot);
        let workspace = Arc::clone(workspace);
        timer.start(
            slint::TimerMode::Repeated,
            std::time::Duration::from_millis(500),
            move || {
                let Some(window) = weak.upgrade() else {
                    return;
                };
                let address = slot.lock().expect("the address lock").address.clone();
                if address.is_empty() {
                    return;
                }
                load_privileges(&window, &address, &workspace);
                load_project_fit(&window, &address);
                let id = window.get_review_id();
                if !id.is_empty()
                    && !window.get_privilege_rows().iter().any(|r| r.id == id)
                    && !window.get_project_fit_rows().iter().any(|r| r.id == id)
                {
                    window.set_review_id("".into());
                }
            },
        );
    }
    timer
}

/// The agent supervisor and the timer that reads it, kept together because the window owns neither.
///
/// A Slint timer stops when it is dropped, and a supervisor that is dropped is a handle that cannot
/// stop its child, so one value holds both and `run` keeps it until the window closes.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
struct LocalAgent {
    _timer: std::rc::Rc<slint::Timer>,
    supervisor: std::rc::Rc<std::cell::RefCell<Option<agent::Supervisor>>>,
}

#[cfg(not(any(target_os = "android", target_os = "ios")))]
impl LocalAgent {
    /// Stops the agent this window started.
    fn stop(&self) {
        if let Some(supervisor) = self.supervisor.borrow().as_ref() {
            supervisor.stop();
        }
    }
}

#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn wire_folder_access(
    window: &AppWindow,
    held: &std::rc::Rc<std::cell::RefCell<Option<agent::Supervisor>>>,
    data_dir: &Path,
) {
    let weak = window.as_weak();
    window.on_folder_pick(move || {
        let weak = weak.clone();
        std::thread::spawn(move || {
            if let Some(folder) = rfd::FileDialog::new()
                .set_title("Choose a project folder")
                .pick_folder()
            {
                let _ = weak.upgrade_in_event_loop(move |window| {
                    window.set_folder_input(folder.display().to_string().into());
                });
            }
        });
    });
    let retry = held.clone();
    let weak = window.as_weak();
    window.on_tools_retry(move || {
        if retry
            .borrow()
            .as_ref()
            .is_some_and(|s| matches!(s.state(), agent::State::Stopped(_)))
        {
            retry.borrow_mut().take();
            if let Some(w) = weak.upgrade() {
                w.set_shared_folder("".into());
                w.set_folder_input("".into());
                w.set_tools_status("Connecting local tools…".into());
            }
        }
    });
    let held = held.clone();
    let data_dir = data_dir.to_owned();
    let weak = window.as_weak();
    window.on_folder_apply(move |input| {
        let Some(window) = weak.upgrade() else { return };
        let borrowed = held.borrow();
        let Some(supervisor) = borrowed.as_ref() else {
            return;
        };
        apply_folder_access(&window, supervisor, &data_dir, &input);
    });
}

#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn apply_folder_access(
    window: &AppWindow,
    supervisor: &agent::Supervisor,
    data_dir: &Path,
    input: &str,
) {
    let home = std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(std::path::PathBuf::from)
        .unwrap_or_default();
    let path = if input.is_empty() {
        None
    } else {
        match agent::project_folder(input, data_dir, &home) {
            Ok(folder) => Some(folder),
            Err(error) => {
                window.set_folder_note(error.message().into());
                return;
            }
        }
    };
    let label = path
        .as_ref()
        .map(|p| p.display().to_string())
        .unwrap_or_default();
    if !label.is_empty() {
        let mut draft = window.get_chat_prompt().to_string();
        if draft.contains(input) {
            draft = draft.replacen(input, &label, 1);
        } else {
            draft.push_str(&format!("\nProject folder on this computer: {label}"));
        }
        window.set_chat_prompt(draft.into());
    }
    // A later mention after revocation must offer a fresh grant.
    window.set_folder_input("".into());
    supervisor.share(path);
    window.set_shared_folder(label.into());
    window.set_tools_ready(false);
    window.set_tools_status("Reconnecting local tools…".into());
    window.set_folder_note("".into());
    window.set_tools_open(false);
}

#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn refresh_tools(window: &AppWindow, supervisor: &agent::Supervisor, slot: &Arc<Mutex<Embedded>>) {
    // The footer is the hub's answer, not the supervisor's. The supervisor is a
    // child process: it can be up while the hub has no session, and a footer that
    // printed "running" then would say a tool call works when it does not. Its
    // sentence is drawn only as the *reason* beside a machine the hub calls absent
    // or pending, and an active machine's line ignores it.
    let address = slot.lock().expect("the address lock").address.clone();
    if address.is_empty() {
        return;
    }
    let Ok(reading) = block_on(machine::read(&address)) else {
        window.set_tools_ready(false);
        window.set_tools_status("Checking the local connection…".into());
        return;
    };
    let state = supervisor.state();
    window.set_tools_stopped(matches!(state, agent::State::Stopped(_)));
    let active = reading
        .as_ref()
        .is_some_and(|m| m.local && m.state == "active")
        && matches!(state, agent::State::Connected);
    window.set_tools_ready(active);
    window.set_tools_status(
        if active {
            "Local tools connected"
        } else {
            "Chat only · local tools offline"
        }
        .into(),
    );
    window.set_machine_line(
        machine::line(
            reading.as_ref(),
            Some(&state.message()),
            aerie_core::now_unix(),
        )
        .into(),
    );
}

/// Starts the local agent and keeps the footer's machine line in step with it.
///
/// Nothing here waits: the agent port is bound on the hub's thread a moment after `start` returns, so
/// the first ticks look for it and do nothing until it is there. That is the same rule the rest of the
/// window follows — a read made before the hub answers is a read that finds nothing.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn start_local_agent(
    window: &AppWindow,
    data_dir: &Path,
    slot: &Arc<Mutex<Embedded>>,
) -> LocalAgent {
    window.set_tools_status("Connecting local tools…".into());
    let timer = std::rc::Rc::new(slint::Timer::default());
    let supervisor: std::rc::Rc<std::cell::RefCell<Option<agent::Supervisor>>> =
        std::rc::Rc::new(std::cell::RefCell::new(None));
    wire_folder_access(window, &supervisor, data_dir);
    {
        let weak = window.as_weak();
        let slot = Arc::clone(slot);
        let held = std::rc::Rc::clone(&supervisor);
        let data_dir = data_dir.to_path_buf();
        timer.start(
            slint::TimerMode::Repeated,
            std::time::Duration::from_millis(500),
            move || {
                let Some(window) = weak.upgrade() else {
                    return;
                };
                let mut started = held.borrow_mut();
                if started.is_none() {
                    let address = slot
                        .lock()
                        .expect("the address lock")
                        .agent_address
                        .lock()
                        .expect("the agent address slot")
                        .clone();
                    if address.is_empty() {
                        return;
                    }
                    *started = Some(agent::start(&data_dir, &address));
                }
                if let Some(supervisor) = started.as_ref() {
                    refresh_tools(&window, supervisor, &slot);
                }
            },
        );
    }
    LocalAgent {
        _timer: timer,
        supervisor,
    }
}

/// Starts the hub this desktop owns, then paints what it reports.
///
/// The window is already open, because a person who double-clicks an icon should see a window and
/// not an empty screen while a store opens. The hub runs on a thread of its own with a runtime of
/// its own, so a slow first start cannot stall the window, and every property is set from the event
/// loop once the answer exists.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn start_own_hub(
    window: &AppWindow,
    data_dir: &Path,
    address: &Arc<Mutex<Embedded>>,
    workspace: &Arc<Mutex<Workspace>>,
) {
    let weak = window.as_weak();
    let dir = data_dir.to_path_buf();
    let address = Arc::clone(address);
    let workspace = Arc::clone(workspace);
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
                        embedded.agent_address = Arc::clone(&running.agent_address);
                    }
                    refresh(&window, &address, &running.data_dir, &workspace);
                }
                Err(error) => {
                    window.set_status_line("Hub did not start".into());
                    window.set_status_detail(error.to_string().into());
                }
            }
        });
    });
}

/// The word a person reads for a usage profile, not the word the store keeps.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn profile_label(value: &str) -> String {
    match value {
        "solo" => "Solo",
        "small_team" => "Small team",
        "release_squad" => "Release squad",
        "custom" => "Custom",
        other => other,
    }
    .to_owned()
}

/// The network answer as the wizard offered it.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn network_label(value: &str) -> String {
    match value {
        "skip" => "Not now",
        "credential" => "This machine's Tailscale network",
        "join" => "Join a network with a code",
        other => other,
    }
    .to_owned()
}

/// The team answer as the wizard offered it.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn team_label(value: &str) -> String {
    match value {
        "skip" => "Not now",
        "create" => "Create a team",
        "join" => "Join a team with a code",
        other => other,
    }
    .to_owned()
}

/// Who supervises the squad the chosen profile makes, in the words the summary can use.
///
/// Solo has no squad; Custom names no bots by itself, so its supervisor is a choice for Settings. A
/// role is a label and still grants nothing, which the summary does not restate on every row.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn supervisor_label(value: &str) -> String {
    match value {
        "small_team" => "Coordinator (the squad's supervisor)".to_owned(),
        "release_squad" => "Supervisor (the squad's coordinator)".to_owned(),
        "solo" => "None — Solo has no squad".to_owned(),
        _ => "None named yet — choose one in Settings → How you work".to_owned(),
    }
}

/// Whether the first run leaves a budget in place.
///
/// The wizard asks for no budget, so a fresh installation starts uncapped and says so rather than
/// leaving a person to assume one exists. A person sets a bot or squad budget afterwards, from the
/// command line, and the summary's sentence names no number it did not read.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
const BUDGET_LABEL: &str = "None yet — bots run uncapped until you set a budget.";

/// Fills the wizard's summary with the answers and the deployment facts a person should see before
/// they press Finish.
///
/// The checklist is not run here: it needs an owner, and the owner is created by the button this
/// step precedes. What is shown instead is what the window already knows — the address it will serve
/// on and where the master key went — plus the fact that the full checklist appears in Settings.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn fill_wizard_summary(window: &AppWindow, slot: &Arc<Mutex<Embedded>>) {
    let (address, key) = {
        let embedded = slot.lock().expect("the address lock");
        let key = *embedded.key_method.lock().expect("the key method");
        (embedded.address.clone(), key)
    };
    let models = if window.get_setup_provider_mode() == "none" {
        "No model provider".to_owned()
    } else if window.get_setup_base_url().is_empty() || window.get_setup_models().is_empty() {
        "Not configured".to_owned()
    } else {
        format!(
            "{} · {}",
            window.get_setup_base_url(),
            window.get_setup_models()
        )
    };
    let rows = vec![
        PanelRow {
            title: "Name".into(),
            detail: window.get_setup_name().to_string().into(),
        },
        PanelRow {
            title: "Owner".into(),
            detail: window.get_setup_owner().to_string().into(),
        },
        PanelRow {
            title: "How you work".into(),
            detail: profile_label(&window.get_setup_profile()).into(),
        },
        PanelRow {
            title: "Supervisor".into(),
            detail: supervisor_label(&window.get_setup_profile()).into(),
        },
        PanelRow {
            title: "Budget".into(),
            detail: BUDGET_LABEL.into(),
        },
        PanelRow {
            title: "Models".into(),
            detail: models.into(),
        },
        PanelRow {
            title: "Network".into(),
            detail: network_label(&window.get_setup_network_mode()).into(),
        },
        PanelRow {
            title: "Team".into(),
            detail: team_label(&window.get_setup_team_mode()).into(),
        },
        PanelRow {
            title: "Hub address".into(),
            detail: format!("{address} — loopback only, so no other host reaches it").into(),
        },
        PanelRow {
            title: "Master key".into(),
            detail: key.to_owned().into(),
        },
        PanelRow {
            title: "Security checklist".into(),
            detail: "Settings → Security checks the owner, provider, key, fleet, machines, audit chain, and restore drill, and names the doctor command."
                .into(),
        },
    ];
    window.set_setup_summary(slint::ModelRc::new(slint::VecModel::from(rows)));
}

/// Connects the first-run wizard and the rename control to the hub.
///
/// The wizard is a modal and it is the only way in on a fresh hub, so it owns the whole first run: the
/// steps are its state, and this is the step machine. Every step that can fail does so into the card's
/// own message, because a person who is three steps in should not be sent back to the first one by a
/// refusal.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn wire_setup(
    window: &AppWindow,
    data_dir: &Path,
    slot: &Arc<Mutex<Embedded>>,
    workspace: &Arc<Mutex<Workspace>>,
) {
    // The presets are the store's own list, so the wizard cannot drift from the provider form.
    let presets: Vec<slint::SharedString> = aerie_store::providers::PRESETS
        .iter()
        .map(|preset| slint::SharedString::from(preset.name))
        .collect();
    window.set_setup_presets(slint::ModelRc::new(slint::VecModel::from(presets)));
    let preset_rows = store_preset_rows();
    window.set_setup_preset_rows(slint::ModelRc::new(slint::VecModel::from(preset_rows)));

    let packs = aerie_hub::packs::built_in_choices();
    let pack_names: Vec<slint::SharedString> =
        packs.iter().map(|(_, name)| name.clone().into()).collect();
    window.set_setup_pack_names(slint::ModelRc::new(slint::VecModel::from(pack_names)));

    // Filling the form from a preset writes nothing: it sets the address and clears the model list,
    // because a list fetched from another endpoint is not a list this one serves.
    window.on_setup_preset({
        let weak = window.as_weak();
        move |name| setup_preset(weak.clone(), name)
    });

    // Moving between steps is the window's own business: nothing is sent to the hub until the last
    // step, so Back never loses an answer and no step does a network call on entry.
    window.on_setup_next({
        let weak = window.as_weak();
        let slot = Arc::clone(slot);
        move || setup_next(weak.clone(), &slot)
    });
    window.on_setup_back({
        let weak = window.as_weak();
        move || setup_back(weak.clone())
    });
    window.on_setup_skip({
        let weak = window.as_weak();
        let slot = Arc::clone(slot);
        move || setup_skip(weak.clone(), &slot)
    });
    // A summary row's Edit action returns to the step that owns that answer. Any line the last
    // attempt left on the summary is cleared, because the person is going back to change it.
    window.on_setup_edit({
        let weak = window.as_weak();
        move |step| {
            let Some(window) = weak.upgrade() else {
                return;
            };
            if window.get_local_setup() && matches!(step, 2 | 4 | 5) {
                window.set_local_setup(false);
            }
            window.set_wizard_step(if window.get_local_setup() && step == 1 {
                0
            } else {
                step.clamp(0, 6)
            });
            window.set_wizard_message(slint::SharedString::default());
            window.set_wizard_hint(slint::SharedString::default());
        }
    });

    // The local single-user path: record the two optional steps' own "none" and go to the summary.
    // The name, owner, and model steps are untouched, so their validation still decides whether the
    // hub will accept the run; this only spares a person two screens they do not need on one machine.
    window.on_setup_quick_start({
        let weak = window.as_weak();
        let slot = Arc::clone(slot);
        move || setup_quick_start(weak.clone(), &slot)
    });

    // Asking an endpoint for its models, from the Models step.
    window.on_setup_discover_models({
        let weak = window.as_weak();
        let slot = Arc::clone(slot);
        move |base_url, api_key| setup_discover_models(weak.clone(), &slot, base_url, api_key)
    });

    // Checking a network answer: a credential is verified by recording it, and a join code is checked
    // for its shape and turned into the command the person has to run.
    window.on_setup_check_network({
        let weak = window.as_weak();
        let slot = Arc::clone(slot);
        move |mode, dns_name, credential, join_code| {
            setup_check_network(weak.clone(), &slot, mode, dns_name, credential, join_code);
        }
    });

    // Finishing: the owner and the provider first, because that is what makes a hub a hub; then the
    // optional parts, each reported on its own so one failure does not undo the rest.
    window.on_setup_finish({
        let weak = window.as_weak();
        let dir = data_dir.to_path_buf();
        let slot = Arc::clone(slot);
        let workspace = Arc::clone(workspace);
        let packs = packs.clone();
        move || setup_finish(weak.clone(), &dir, &slot, &workspace, &packs)
    });

    window.on_rename({
        let weak = window.as_weak();
        let dir = data_dir.to_path_buf();
        let slot = Arc::clone(slot);
        let workspace = Arc::clone(workspace);
        move |name| setup_rename(weak.clone(), &dir, &slot, &workspace, &name)
    });
}

/// Fills the provider form from one of the store's presets; nothing is written.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn setup_preset(weak: slint::Weak<AppWindow>, name: slint::SharedString) {
    let Some(window) = weak.upgrade() else {
        return;
    };
    let Some(preset) = aerie_store::providers::preset(name.as_str()) else {
        return;
    };
    window.set_setup_base_url(preset.base_url.into());
    window.set_setup_reasoning(preset.reasoning.as_str().into());
    window.set_setup_provider_mode("provider".into());
    window.set_setup_models(slint::SharedString::default());
    if !preset.needs_key {
        window.set_setup_api_key(slint::SharedString::default());
    }
}

/// Moves the wizard one step forward, and clears the line the last step may have written.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn wizard_advance(window: &AppWindow, slot: &Arc<Mutex<Embedded>>) {
    let step = window.get_wizard_step();
    let next = match (window.get_local_setup(), step) {
        (true, 0) if window.get_setup_profile_solo() => {
            if window.get_setup_owner().trim().is_empty()
                || window.get_setup_name().trim().is_empty()
            {
                window.set_wizard_message("Enter an installation and an account name.".into());
                return;
            }
            window.set_setup_profile("solo".into());
            window.set_setup_pack_index(0);
            window.set_setup_network_mode("skip".into());
            window.set_setup_team_mode("skip".into());
            3
        }
        (true, 3) => 6,
        _ => (step + 1).min(6),
    };
    window.set_wizard_step(next);
    if next == 6 {
        fill_wizard_summary(window, slot);
    }
    window.set_wizard_message(slint::SharedString::default());
    window.set_wizard_hint(slint::SharedString::default());
}

/// The Next control: one step forward, so nothing is sent to the hub yet.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn setup_next(weak: slint::Weak<AppWindow>, slot: &Arc<Mutex<Embedded>>) {
    if let Some(window) = weak.upgrade() {
        wizard_advance(&window, slot);
    }
}

/// The Back control: one step back, losing no answer.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn setup_back(weak: slint::Weak<AppWindow>) {
    let Some(window) = weak.upgrade() else {
        return;
    };
    let step = window.get_wizard_step();
    if step > 0 {
        window.set_wizard_step(match (window.get_local_setup(), step) {
            (true, 6) => 3,
            (true, 3) => 0,
            _ => step - 1,
        });
    }
    window.set_wizard_message(slint::SharedString::default());
    window.set_wizard_hint(slint::SharedString::default());
}

/// The Skip control: records the step's own "none", then moves on.
///
/// Skipping is choosing the step's own "none": the answer is recorded, so the summary says what was
/// skipped rather than leaving a blank that looks unfinished. The step numbers moved by one when
/// "How do you work?" became step 2. The profile step is skippable and its skip is Solo, the default
/// product: `skip` records the step's own "none", and this step's "none" is one planner.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn setup_skip(weak: slint::Weak<AppWindow>, slot: &Arc<Mutex<Embedded>>) {
    let Some(window) = weak.upgrade() else {
        return;
    };
    match window.get_wizard_step() {
        2 => window.set_setup_profile(chosen_profile(&window)),
        3 => window.set_setup_provider_mode("none".into()),
        4 => window.set_setup_network_mode("skip".into()),
        5 => window.set_setup_team_mode("skip".into()),
        _ => {}
    }
    wizard_advance(&window, slot);
}

/// The profile the profile step's own answers name.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn chosen_profile(window: &AppWindow) -> slint::SharedString {
    if window.get_setup_profile_solo() {
        "solo".into()
    } else if window.get_setup_profile_small_team() {
        "small_team".into()
    } else if window.get_setup_profile_release_squad() {
        "release_squad".into()
    } else {
        "custom".into()
    }
}

/// The single-user shortcut: the two optional steps' own "none", then the summary.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn setup_quick_start(weak: slint::Weak<AppWindow>, slot: &Arc<Mutex<Embedded>>) {
    let Some(window) = weak.upgrade() else {
        return;
    };
    window.set_setup_network_mode("skip".into());
    window.set_setup_team_mode("skip".into());
    window.set_wizard_step(6);
    fill_wizard_summary(&window, slot);
    window.set_wizard_message(slint::SharedString::default());
    window.set_wizard_hint(slint::SharedString::default());
}

/// Asks the endpoint for its models, off the event loop, and paints the answer.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn setup_discover_models(
    weak: slint::Weak<AppWindow>,
    slot: &Arc<Mutex<Embedded>>,
    base_url: slint::SharedString,
    api_key: slint::SharedString,
) {
    let Some(window) = weak.upgrade() else {
        return;
    };
    window.set_wizard_busy(true);
    window.set_wizard_hint("Asking the endpoint for its models…".into());
    let address = slot.lock().expect("the address lock").address.clone();
    std::thread::spawn(move || {
        let answer = block_on(hub::discover_catalog(
            &address,
            "",
            base_url.as_str(),
            api_key.as_str(),
        ));
        let _ = slint::invoke_from_event_loop(move || {
            let Some(window) = weak.upgrade() else {
                return;
            };
            window.set_wizard_busy(false);
            match answer {
                Ok(discovered) => {
                    window.set_setup_models(discovered.models.join(", ").into());
                    window.set_wizard_hint(
                        format!(
                            "Found {} chat models. Prices are stored when setup finishes.",
                            discovered.models.len()
                        )
                        .into(),
                    );
                    window.set_wizard_message(slint::SharedString::default());
                }
                Err(error) => {
                    window.set_wizard_message(error.message().into());
                    window.set_wizard_hint(slint::SharedString::default());
                }
            }
        });
    });
}

/// Checks a network answer: a join code is checked for its shape, a credential by recording it.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn setup_check_network(
    weak: slint::Weak<AppWindow>,
    slot: &Arc<Mutex<Embedded>>,
    mode: slint::SharedString,
    dns_name: slint::SharedString,
    credential: slint::SharedString,
    join_code: slint::SharedString,
) {
    let Some(window) = weak.upgrade() else {
        return;
    };
    // Nothing is sent to the hub for a join code: the code joins a machine to a network, and the hub
    // is not the thing that joins it. The command is what the person runs.
    if mode.as_str() == "join" {
        let code = join_code.to_string();
        let command = format!("tailscale up --auth-key={}", code.trim());
        window.set_setup_join_command(command.into());
        window.set_wizard_message(if code.trim().starts_with("tskey-") {
            slint::SharedString::default()
        } else {
            "a Tailscale join code starts with tskey-".into()
        });
        return;
    }
    let address = slot.lock().expect("the address lock").address.clone();
    if address.is_empty() {
        return;
    }
    window.set_wizard_busy(true);
    window.set_wizard_hint("Asking Tailscale about this credential…".into());
    let dns = dns_name.to_string();
    let credential = credential.to_string();
    std::thread::spawn(move || {
        let outcome = block_on(hub::save_network(
            &address,
            "configure",
            &hub::NetworkFields {
                secret: credential.clone(),
                dns_name: dns.clone(),
                ..hub::NetworkFields::default()
            },
        ));
        let _ = slint::invoke_from_event_loop(move || {
            let Some(window) = weak.upgrade() else {
                return;
            };
            window.set_wizard_busy(false);
            match outcome {
                Ok(changed) => {
                    // The suffix is derived when the field was left empty, so the sentence names
                    // what the hub recorded rather than what was typed.
                    let recorded = if changed.dns_name.is_empty() {
                        dns.clone()
                    } else {
                        changed.dns_name.clone()
                    };
                    window.set_setup_tailnet_dns(recorded.clone().into());
                    window.set_setup_network_hint(
                        format!("Credential recorded for {recorded}.").into(),
                    );
                    window.set_wizard_hint(
                        "Recorded. Your own devices can reach each other through it; a team gets a network of its own."
                            .into(),
                    );
                    window.set_wizard_message(slint::SharedString::default());
                }
                Err(error) => {
                    window.set_wizard_message(error.message().into());
                    window
                        .set_wizard_hint("You can skip this and add it later in Settings.".into());
                }
            }
        });
    });
}

/// The optional answers the first run records after the owner and provider are written.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
struct SetupAnswers {
    /// `credential`, `join`, or anything else for a step that was skipped.
    network_mode: String,
    /// The network name, or what the hub should derive it from.
    tailnet_dns: String,
    /// The Tailscale credential, when the network step recorded one.
    credential: String,
    /// The join code, when the network step joined a network instead.
    join_code: String,
    /// `create`, `join`, or anything else for a team that is not set up in the wizard.
    team_mode: String,
    /// The name the new team takes.
    team_name: String,
    /// The invitation the join answer accepts.
    team_invite: String,
}

/// The form the finish step submits, from what the window and the pack list hold.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn setup_form(window: &AppWindow, packs: &[(&'static str, String)]) -> hub::SetupForm {
    // The pack the person chose. Generic is the first entry, so an index nobody moved is the
    // default product rather than an empty answer.
    let pack = window
        .get_setup_pack_index()
        .try_into()
        .ok()
        .and_then(|index: usize| packs.get(index))
        .map_or_else(String::new, |(id, _)| (*id).to_owned());
    hub::SetupForm {
        name: window.get_setup_name().to_string(),
        owner: window.get_setup_owner().to_string(),
        // The local first run is passwordless: the platform key store holds the installation key.
        password: String::new(),
        // The "no provider" answer is an empty base URL, which is the hub's own way of saying it
        // answers no model request.
        base_url: if window.get_setup_provider_mode() == "none" {
            String::new()
        } else {
            window.get_setup_base_url().to_string()
        },
        api_key: window.get_setup_api_key().to_string(),
        models: window.get_setup_models().to_string(),
        reasoning: window.get_setup_reasoning().to_string(),
        // The answer to "How do you work?" (§7.15). The hub applies it as part of the first run,
        // through the same store call Settings uses afterwards.
        profile: window.get_setup_profile().to_string(),
        pack,
    }
}

/// The optional answers the finish step submits, read from the window.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn setup_answers(window: &AppWindow) -> SetupAnswers {
    SetupAnswers {
        network_mode: window.get_setup_network_mode().to_string(),
        tailnet_dns: window.get_setup_tailnet_dns().to_string(),
        credential: window.get_setup_tailscale_credential().to_string(),
        join_code: window.get_setup_join_code().to_string(),
        team_mode: window.get_setup_team_mode().to_string(),
        team_name: window.get_setup_team_name().to_string(),
        team_invite: window.get_setup_team_invite().to_string(),
    }
}

/// The finish control: the owner and provider first, then the optional parts, off the event loop.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn setup_finish(
    weak: slint::Weak<AppWindow>,
    data_dir: &Path,
    slot: &Arc<Mutex<Embedded>>,
    workspace: &Arc<Mutex<Workspace>>,
    packs: &[(&'static str, String)],
) {
    let Some(window) = weak.upgrade() else {
        return;
    };
    let form = setup_form(&window, packs);
    let answers = setup_answers(&window);
    let has_model = !form.base_url.trim().is_empty();
    window.set_wizard_busy(true);
    window.set_wizard_hint("The hub is writing the owner and the settings.".into());
    let dir = data_dir.to_path_buf();
    let slot = Arc::clone(slot);
    // The first pass with the workspace happens on the event loop after the hub is set up, so the
    // worker gets a clone and the handler keeps the handle it was given.
    let workspace_after = Arc::clone(workspace);
    std::thread::spawn(move || {
        let outcome = block_on(async {
            let address = slot.lock().expect("the address lock").address.clone();
            let token = hub::first_run_token(&dir, "the application").await?;
            hub::complete_setup(&address, &token, &form).await?;
            if !form.base_url.trim().is_empty() {
                // Persist the pricing and capability metadata for the provider that was just
                // written. A failure is ignored: setup has already succeeded, and the chat models
                // remain usable without prices.
                let _ = hub::discover_models(
                    &address,
                    "default",
                    form.base_url.trim(),
                    form.api_key.trim(),
                )
                .await;
            }
            // The hub exists now, so everything after this is a change a person could also make in
            // Settings. Each refusal is collected rather than thrown away: a network that could not
            // be recorded must not undo an owner.
            Ok::<_, aerie_core::AerieError>(finish_optional(&address, &answers).await)
        });
        let _ = slint::invoke_from_event_loop(move || {
            let Some(window) = weak.upgrade() else {
                return;
            };
            window.set_wizard_busy(false);
            match outcome {
                Ok(notes) => {
                    // The wizard closes only when the hub exists. What could not be done is said on
                    // the line under it, where the person lands.
                    window.set_setup_message(notes.join("; ").into());
                    window.set_wizard_open(false);
                    refresh(&window, &slot, &dir, &workspace_after);
                    // A first answer is one click away: leave a starter question in the composer
                    // when a model was connected and say so. Nothing is sent automatically.
                    if has_model {
                        window.set_chat_prompt("What can you help me do right now?".into());
                        window.set_chat_first_cue(
                            "Model connected. Send your first question, or edit it below.".into(),
                        );
                    } else {
                        window.set_chat_prompt(slint::SharedString::default());
                        window.set_chat_first_cue(
                            "No model is connected yet. Connect one in Settings → Models when you are ready."
                                .into(),
                        );
                    }
                }
                Err(error) => {
                    // A refusal keeps the card open on the last step, with the sentence.
                    window.set_wizard_message(error.message().into());
                    window.set_wizard_hint(slint::SharedString::default());
                }
            }
        });
    });
}

/// Records the optional answers, collecting each refusal as its own note.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
async fn finish_optional(address: &str, answers: &SetupAnswers) -> Vec<String> {
    let mut notes: Vec<String> = Vec::new();
    if let Some(note) = network_note(address, answers).await {
        notes.push(note);
    }
    if let Some(note) = team_note(address, answers).await {
        notes.push(note);
    }
    notes
}

/// Records the network answer, or says why it was not recorded.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
async fn network_note(address: &str, answers: &SetupAnswers) -> Option<String> {
    if answers.network_mode == "credential" {
        return hub::save_network(
            address,
            "configure",
            &hub::NetworkFields {
                secret: answers.credential.clone(),
                dns_name: answers.tailnet_dns.clone(),
                ..hub::NetworkFields::default()
            },
        )
        .await
        .err()
        .map(|error| format!("the network was not configured: {}", error.message()));
    }
    if answers.network_mode == "join" && !answers.join_code.trim().is_empty() {
        let recorded = hub::save_network(
            address,
            "join",
            &hub::NetworkFields {
                dns_name: answers.tailnet_dns.clone(),
                code: answers.join_code.clone(),
                ..hub::NetworkFields::default()
            },
        )
        .await;
        if let Err(error) = recorded {
            return Some(format!(
                "the join code was not recorded: {}",
                error.message()
            ));
        }
    }
    None
}

/// Sets up the team answer, or says why it was not set up.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
async fn team_note(address: &str, answers: &SetupAnswers) -> Option<String> {
    match answers.team_mode.as_str() {
        "create" => hub::save_team(address, "create", "", "", &answers.team_name)
            .await
            .err()
            .map(|error| format!("the team was not created: {}", error.message())),
        "join" => hub::accept_invitation(address, &answers.team_invite)
            .await
            .err()
            .map(|error| format!("the invite was not accepted: {}", error.message())),
        _ => None,
    }
}

/// The rename control: renames the installation and re-reads what the hub says.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn setup_rename(
    weak: slint::Weak<AppWindow>,
    data_dir: &Path,
    slot: &Arc<Mutex<Embedded>>,
    workspace: &Arc<Mutex<Workspace>>,
    name: &slint::SharedString,
) {
    let address = slot.lock().expect("the address lock").address.clone();
    let outcome = block_on(hub::rename(&address, name.as_str()));
    let Some(window) = weak.upgrade() else {
        return;
    };
    match outcome {
        Ok(stored) => window.set_setup_message(format!("Now called {stored}.").into()),
        Err(error) => window.set_setup_message(error.message().into()),
    }
    refresh(&window, slot, data_dir, workspace);
}

/// The friendly footer sentence: the hub's state and whether it has an owner.
///
/// The raw address, key method, and data path belong in the details popover, not in the one line a
/// person sees all day.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn status_summary(needs_setup: bool, has_owner: bool) -> String {
    if needs_setup || !has_owner {
        "Hub needs setup · no owner yet".to_owned()
    } else {
        "Hub healthy · owner created".to_owned()
    }
}

/// The status details behind the footer summary: loopback address, key method, and data path.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn status_detail(address: &str, key_method: &str, data_dir: &Path) -> String {
    format!(
        "Hub address (loopback only): {address}\nKey method: {key_method}\nData path: {}",
        data_dir.display()
    )
}

/// Re-reads the setup route and paints what the hub now says.
///
/// The name comes from the hub and not from the field, so a refusal leaves the old name on screen
/// and a rename that was trimmed shows what was stored.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn refresh(
    window: &AppWindow,
    slot: &Arc<Mutex<Embedded>>,
    data_dir: &Path,
    workspace: &Arc<Mutex<Workspace>>,
) {
    let address = slot.lock().expect("the address lock").address.clone();
    let address = address.as_str();
    match block_on(hub::setup_state(address)) {
        Ok(status) => {
            // The first pass over the hub's data belongs here, where the hub has answered. It used
            // to run while the window was being wired, before the embedded hub had bound, so the bot
            // column stayed empty for the life of the window — and every read keyed off a bot (files,
            // secrets, the conversation) stayed empty with it.
            load_ui_preferences(window, slot);
            if !status.needs_setup {
                // The profile is read before the bots, because it decides whether the left column
                // draws a list and whether the schedule list is drawn at all.
                load_profile(window, slot, workspace);
                // The squad is read before the board and the bots: both draw the selected squad,
                // and the first read is what picks one when nobody has.
                load_squad(window, slot, workspace);
                load_board(window, slot, workspace);
                load_lab(window, slot, workspace);
                load_shared_workspace(window, slot, workspace);
                load_bots(window, slot, workspace);
                load_schedules(window, slot, workspace);
                load_routines(window, slot, workspace);
                load_messages(window, slot, workspace);
                // The manager switch is read at startup so a dashboard the owner enabled in an
                // earlier session shows its top-bar entry without another click or a restart.
                load_management(window, slot);
            }
            window.set_app_name(status.name.clone().into());
            window.set_form_name(status.name.into());
            window.set_needs_setup(status.needs_setup);
            // A hub with no owner has one thing it can do, so the wizard covers the window rather
            // than leaving a person in a shell where nothing works. It is a modal and not a page:
            // there is no conversation, no provider, and nothing to look at behind it.
            window.set_wizard_open(status.needs_setup);
            // An administrator can hide a profile; the wizard draws only what the hub offers, and
            // a previous answer that is no longer offered falls back to the first one it does.
            let offered = |name: &str| status.profiles.iter().any(|profile| profile == name);
            window.set_setup_profile_solo(offered("solo"));
            window.set_setup_profile_small_team(offered("small_team"));
            window.set_setup_profile_release_squad(offered("release_squad"));
            window.set_setup_profile_custom(offered("custom"));
            if status.needs_setup && !offered(window.get_setup_profile().as_str()) {
                let first = status
                    .profiles
                    .first()
                    .cloned()
                    .unwrap_or_else(|| "custom".to_owned());
                window.set_setup_profile(first.into());
            }
            if status.needs_setup {
                window.set_settings_open(false);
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
            window.set_status_line(status_summary(status.needs_setup, status.has_owner).into());
            window.set_status_detail(status_detail(address, key, data_dir).into());
        }
        Err(error) => {
            window.set_status_line("Hub needs attention".into());
            window.set_status_detail(format!("{address}: {error}").into());
        }
    }
}

/// Returns the stored conversation to write this bot's next turn to, creating one when the
/// transcript has none.
///
/// A hub that is not ready or refuses leaves the transcript in memory and says so once; the
/// message is not thrown away. The unsaved transcript is moved onto the new stored conversation so
/// the first question and its answer cannot be split across two keys.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn ensure_conversation(
    address: &str,
    bot: &str,
    window: &AppWindow,
    workspace: &Arc<Mutex<Workspace>>,
) -> Option<String> {
    {
        let state = workspace.lock().expect("the workspace lock");
        if let Some(id) = state.current.get(bot).filter(|id| !id.is_empty()) {
            return Some(id.clone());
        }
    }
    if address.is_empty() {
        window.set_chat_message(
            "the hub is not ready yet; this conversation is not stored until it is".into(),
        );
        return None;
    }
    match block_on(hub::new_conversation(address, bot, "")) {
        Ok(row) => {
            let mut state = workspace.lock().expect("the workspace lock");
            state.current.insert(bot.to_owned(), row.id.clone());
            state.titles.insert(row.id.clone(), row.title.clone());
            let unsaved = conversation::key(bot, None);
            if state.shown == unsaved {
                state.shown = conversation::key(bot, Some(&row.id));
                let target = state.shown.clone();
                state.composer.migrate(&unsaved, &target);
            }
            if let Some(history) = state.histories.remove(&unsaved) {
                state
                    .histories
                    .insert(conversation::key(bot, Some(&row.id)), history);
            }
            Some(row.id)
        }
        Err(error) => {
            window.set_chat_message(
                format!("this conversation is not stored: {}", error.message()).into(),
            );
            None
        }
    }
}

/// Draws the history rows the hub answered.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn paint_history(window: &AppWindow, address: &str, _bot: &str) {
    if address.is_empty() {
        return;
    }
    match block_on(hub::conversations(address, "")) {
        Ok(rows) => {
            let now = aerie_core::now_unix();
            let shown: Vec<ConversationRow> = rows
                .iter()
                .map(|row| ConversationRow {
                    id: row.id.clone().into(),
                    title: {
                        let subject = conversation::subject(&row.title);
                        if subject.is_empty() {
                            "Untitled".to_owned()
                        } else {
                            subject.to_owned()
                        }
                    }
                    .into(),
                    detail: format!(
                        "{} · {}",
                        row.bot,
                        conversation::detail(row.message_count, row.updated_at, now)
                    )
                    .into(),
                })
                .collect();
            window.set_chat_history_rows(slint::ModelRc::new(slint::VecModel::from(shown)));
            window.set_chat_history_message(slint::SharedString::default());
        }
        Err(error) => window.set_chat_history_message(error.message().into()),
    }
}

/// Restores the newest stored conversation for the selected bot when the window has none.
///
/// This is what makes yesterday's conversation reachable after a restart without a click. A
/// transcript that already has turns is left alone: it may be newer than the stored row.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn restore_recent(window: &AppWindow, address: &str, workspace: &Arc<Mutex<Workspace>>) {
    if address.is_empty() {
        return;
    }
    let bot = {
        let state = workspace.lock().expect("the workspace lock");
        conversation_name(&state)
    };
    let (has_current, has_history) = {
        let state = workspace.lock().expect("the workspace lock");
        (
            state.current.get(&bot).is_some_and(|id| !id.is_empty()),
            current_history(&state, &bot).is_some_and(|history| !history.is_empty()),
        )
    };
    if has_current || has_history {
        return;
    }
    let Ok(rows) = block_on(hub::conversations(address, &bot)) else {
        return;
    };
    let Some(row) = rows.first() else {
        return;
    };
    let Ok(stored) = block_on(hub::conversation(address, &row.id)) else {
        return;
    };
    {
        let mut state = workspace.lock().expect("the workspace lock");
        state.current.insert(bot.clone(), row.id.clone());
        state
            .titles
            .insert(row.id.clone(), stored.conversation.title.clone());
        let messages = stored
            .messages
            .iter()
            .filter_map(|message| {
                let role = match message.role.as_str() {
                    "user" => "user",
                    "assistant" => "assistant",
                    _ => return None,
                };
                Some(hub::ChatMessage {
                    role,
                    content: message.content.clone(),
                    sender: message.sender.clone(),
                    thread_id: message.thread_id.clone(),
                    created_at: message.created_at,
                })
            })
            .collect();
        state
            .histories
            .insert(conversation::key(&bot, Some(&row.id)), messages);
    }
    paint_chat(window, workspace);
    paint_context(window, workspace);
}

/// Reads the history list and, when there is nothing in the transcript, restores the newest
/// conversation.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn refresh_conversations(window: &AppWindow, address: &str, workspace: &Arc<Mutex<Workspace>>) {
    let bot = {
        let state = workspace.lock().expect("the workspace lock");
        conversation_name(&state)
    };
    paint_history(window, address, &bot);
    restore_recent(window, address, workspace);
}

/// Opens one stored conversation: its turns replace the transcript of the bot it belongs to.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn open_conversation(
    window: &AppWindow,
    slot: &Arc<Mutex<Embedded>>,
    workspace: &Arc<Mutex<Workspace>>,
    id: String,
    ordinal: Option<usize>,
) {
    if window.get_chat_busy() {
        window.set_chat_message("Wait for the current reply before opening stored history.".into());
        return;
    }
    let origin = {
        let mut state = workspace.lock().expect("workspace");
        state.open_generation += 1;
        (state.shown.clone(), state.open_generation)
    };
    let address = slot.lock().expect("the address lock").address.clone();
    let weak = window.as_weak();
    let workspace = Arc::clone(workspace);
    let view_slot = Arc::clone(slot);
    std::thread::spawn(move || {
        let outcome = block_on(hub::conversation(&address, &id));
        let _ = slint::invoke_from_event_loop(move || {
            let Some(window) = weak.upgrade() else {
                return;
            };
            let current = {
                let state = workspace.lock().expect("workspace");
                state.shown == origin.0 && state.open_generation == origin.1
            };
            if window.get_chat_busy() || !current {
                return;
            }
            match outcome {
                Ok(stored) => {
                    let bot = stored.conversation.bot.clone();
                    let index = {
                        let state = workspace.lock().expect("workspace");
                        state.bots.iter().position(|b| b.name == bot)
                    };
                    let Some(index) = index else {
                        window.set_chat_message(
                            "The original bot is unavailable in this workspace.".into(),
                        );
                        return;
                    };
                    let skipped = usize::try_from(stored.conversation.message_count)
                        .unwrap_or_default()
                        .saturating_sub(stored.messages.len());
                    let focus = ordinal
                        .and_then(|n| n.checked_sub(skipped))
                        .filter(|&n| n < stored.messages.len())
                        .and_then(|n| stored.messages[..=n].iter().rposition(|m| m.role == "user"));
                    {
                        let mut state = workspace.lock().expect("the workspace lock");
                        state.selected = index;
                        state.current.insert(bot.clone(), id.clone());
                        state
                            .titles
                            .insert(id.clone(), stored.conversation.title.clone());
                        let messages: Vec<hub::ChatMessage> = stored
                            .messages
                            .iter()
                            .filter_map(|message| {
                                let role = match message.role.as_str() {
                                    "user" => "user",
                                    "assistant" => "assistant",
                                    _ => return None,
                                };
                                Some(hub::ChatMessage {
                                    role,
                                    content: message.content.clone(),
                                    sender: message.sender.clone(),
                                    thread_id: message.thread_id.clone(),
                                    created_at: message.created_at,
                                })
                            })
                            .collect();
                        state
                            .histories
                            .insert(conversation::key(&bot, Some(&id)), messages);
                        state.chat_filter = None;
                    }
                    window.set_bot_index(i32::try_from(index).unwrap_or_default());
                    paint_bots(&window, &workspace);
                    window.set_chat_history_open(false);
                    window.set_chat_message(slint::SharedString::default());
                    paint_chat(&window, &workspace);
                    if let Some(start) = focus {
                        workspace.lock().expect("workspace").chat_filter = Some(start);
                        paint_chat(&window, &workspace);
                    } else if ordinal.is_some() {
                        window.set_chat_message(
                            "Match outside the recent transcript. See the search excerpt.".into(),
                        );
                    }
                    refresh_selected(&window, &view_slot, &workspace);
                    paint_context(&window, &workspace);
                    load_subtasks(&window, &view_slot, &workspace);
                }
                Err(error) => window.set_chat_message(error.message().into()),
            }
        });
    });
}

/// Connects the chat surface to the hub this window started.
///
/// The conversation is kept here, in memory, and the whole of it goes with each prompt so a
/// follow-up keeps its context. The send runs on a thread of its own, because a model reply takes
/// seconds and the window has to stay open and busy while it arrives. No key is sent: the hub
/// answers a loopback peer as the owner (ADR 0032).
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn wire_chat(window: &AppWindow, slot: &Arc<Mutex<Embedded>>, workspace: &Arc<Mutex<Workspace>>) {
    composer::wire(window, slot, workspace);
    wire_chat_chat_send(window, slot, workspace);
    wire_chat_chat_new(window, slot, workspace);
    wire_chat_chat_export(window, workspace);
    wire_chat_chat_history_toggle(window, slot, workspace);
    wire_chat_chat_history_chosen(window, slot, workspace);
    wire_chat_chat_stop(window, slot, workspace);
    wire_chat_chat_retry(window, slot, workspace);
    wire_chat_chat_copy(window, workspace);
    wire_chat_chat_copy_code(window, workspace);
    wire_chat_chat_copy_link(window);
    wire_chat_chat_quote(window, workspace);
    wire_chat_chat_open_thread(window, slot, workspace);
    wire_chat_chat_search(window, slot, workspace);
    wire_chat_chat_search_chosen(window, slot, workspace);
    wire_chat_chat_outline(window, workspace);
    wire_chat_chat_trace_replay(window, workspace);
    wire_chat_chat_trace_history(window, slot, workspace);
    wire_activity(window, slot);
}

/// Wires the read-only replay controls for the last finished run.
///
/// Replay steps only through the event list the window already holds. It sends nothing to the hub
/// and changes no tool or approval state.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn wire_chat_chat_trace_replay(window: &AppWindow, workspace: &Arc<Mutex<Workspace>>) {
    window.on_trace_replay_start({
        let weak = window.as_weak();
        let workspace = Arc::clone(workspace);
        move || {
            let Some(window) = weak.upgrade() else {
                return;
            };
            {
                let mut state = workspace.lock().expect("the workspace lock");
                if state.trace_running || state.trace_events.is_empty() {
                    return;
                }
                state.trace_replay_events = state.trace_events.clone();
                state.trace_replay = Some(0);
            }
            paint_trace(&window, &workspace);
        }
    });
    window.on_trace_replay_prev({
        let weak = window.as_weak();
        let workspace = Arc::clone(workspace);
        move || {
            let Some(window) = weak.upgrade() else {
                return;
            };
            {
                let mut state = workspace.lock().expect("the workspace lock");
                if let Some(cursor) = state.trace_replay.as_mut() {
                    *cursor = cursor.saturating_sub(1);
                } else {
                    return;
                }
            }
            paint_trace(&window, &workspace);
        }
    });
    window.on_trace_replay_next({
        let weak = window.as_weak();
        let workspace = Arc::clone(workspace);
        move || {
            let Some(window) = weak.upgrade() else {
                return;
            };
            {
                let mut state = workspace.lock().expect("the workspace lock");
                let last = state.trace_replay_events.len().saturating_sub(1);
                if let Some(cursor) = state.trace_replay.as_mut() {
                    *cursor = (*cursor + 1).min(last);
                } else {
                    return;
                }
            }
            paint_trace(&window, &workspace);
        }
    });
    window.on_trace_replay_close({
        let weak = window.as_weak();
        let workspace = Arc::clone(workspace);
        move || {
            let Some(window) = weak.upgrade() else {
                return;
            };
            {
                let mut state = workspace.lock().expect("the workspace lock");
                state.trace_replay = None;
                state.trace_replay_events.clear();
            }
            paint_trace(&window, &workspace);
        }
    });
}

/// One stored run in the Context RUN history picker.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn trace_run_row(run: &hub::TraceRun, now: i64) -> TraceRunRow {
    let actor = if run.actor.is_empty() {
        run.run_id.as_str()
    } else {
        run.actor.as_str()
    };
    let state = if run.state.is_empty() {
        "stored"
    } else {
        run.state.as_str()
    };
    let count = run.event_count.max(0);
    let noun = if count == 1 { "event" } else { "events" };
    TraceRunRow {
        id: run.run_id.clone().into(),
        title: format!("{actor} · {state}").into(),
        detail: format!("{count} {noun} · {}", conversation::ago(run.last_ts, now)).into(),
    }
}

#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn activity_rows(runs: &[hub::TraceRun], now: i64) -> Vec<TraceRunRow> {
    let mut seen = std::collections::BTreeSet::new();
    let mut items: Vec<_> = runs
        .iter()
        .filter(|r| !r.run_id.is_empty() && seen.insert(&r.run_id))
        .collect();
    items.sort_by_key(|r| match r.state.as_str() {
        "failed" | "blocked" => 0,
        "running" => 1,
        _ => 2,
    });
    items.into_iter().map(|r| trace_run_row(r, now)).collect()
}

#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn wire_activity(window: &AppWindow, slot: &Arc<Mutex<Embedded>>) {
    let weak = window.as_weak();
    let slot = slot.clone();

    window.on_activity_refresh(move || {
        let Some(w) = weak.upgrade() else { return };
        if !w.get_activity_open() || w.get_activity_loading() {
            return;
        }
        let address = slot.lock().expect("address").address.clone();
        if address.is_empty() {
            w.set_activity_status("Hub disconnected. Last known results.".into());
            return;
        }
        w.set_activity_loading(true);
        let weak = weak.clone();
        std::thread::spawn(move || {
            let runs = block_on(hub::trace_runs(&address, 50));
            let _ = slint::invoke_from_event_loop(move || {
                let Some(w) = weak.upgrade() else { return };
                w.set_activity_loading(false);
                match runs {
                    Ok(rows) => {
                        let items = activity_rows(&rows, aerie_core::now_unix());
                        w.set_activity_status(
                            if items.is_empty() {
                                "No recorded runs."
                            } else {
                                "Recent runs · failures and active work first"
                            }
                            .into(),
                        );
                        w.set_activity_runs(slint::ModelRc::new(slint::VecModel::from(items)));
                    }
                    Err(_) => w.set_activity_status(
                        "Run updates interrupted. Results may be stale.".into(),
                    ),
                }
            });
        });
    });
}

#[cfg(all(test, not(any(target_os = "android", target_os = "ios"))))]
#[test]
fn activity_prioritizes_real_failures_and_deduplicates_ids() {
    let run = |id: &str, state: &str| hub::TraceRun {
        run_id: id.to_owned(),
        state: state.to_owned(),
        ..Default::default()
    };
    let items = activity_rows(
        &[
            run("A", "done"),
            run("B", "running"),
            run("C", "failed"),
            run("C", "failed"),
        ],
        100,
    );
    assert_eq!(
        items.iter().map(|r| r.id.as_str()).collect::<Vec<_>>(),
        ["C", "B", "A"]
    );
}

/// Wires the stored-run picker in the Context RUN area.
///
/// Opening it lists recent persisted runs. Choosing one reads its stored events with
/// `/window/trace?run=` and hands them to the same read-only Prev/Next/Close replay controls; no
/// tool is run and no approval is asked again.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn wire_chat_chat_trace_history(
    window: &AppWindow,
    slot: &Arc<Mutex<Embedded>>,
    workspace: &Arc<Mutex<Workspace>>,
) {
    window.on_trace_history_toggle({
        let weak = window.as_weak();
        let slot = Arc::clone(slot);
        move || {
            let Some(window) = weak.upgrade() else {
                return;
            };
            let open = !window.get_trace_history_open();
            window.set_trace_history_open(open);
            if !open {
                return;
            }
            let address = slot.lock().expect("the address lock").address.clone();
            if address.is_empty() {
                window.set_trace_history_rows(slint::ModelRc::new(slint::VecModel::from(Vec::<
                    TraceRunRow,
                >::new(
                ))));
                window.set_trace_history_message("The hub is not ready yet.".into());
                return;
            }
            window.set_trace_history_message("Loading recent runs…".into());
            let weak = window.as_weak();
            std::thread::spawn(move || {
                let outcome = block_on(hub::trace_runs(&address, 20));
                let _ = slint::invoke_from_event_loop(move || {
                    let Some(window) = weak.upgrade() else {
                        return;
                    };
                    match outcome {
                        Ok(runs) => {
                            let now = aerie_core::now_unix();
                            let rows: Vec<TraceRunRow> =
                                runs.iter().map(|run| trace_run_row(run, now)).collect();
                            window.set_trace_history_rows(slint::ModelRc::new(
                                slint::VecModel::from(rows),
                            ));
                            window.set_trace_history_message(if runs.is_empty() {
                                "No stored runs yet. A finished turn is kept here for replay."
                                    .into()
                            } else {
                                slint::SharedString::default()
                            });
                        }
                        Err(error) => {
                            window.set_trace_history_rows(slint::ModelRc::new(
                                slint::VecModel::from(Vec::<TraceRunRow>::new()),
                            ));
                            window.set_trace_history_message(error.message().into());
                        }
                    }
                });
            });
        }
    });
    window.on_trace_history_chosen({
        let weak = window.as_weak();
        let slot = Arc::clone(slot);
        let workspace = Arc::clone(workspace);
        move |id| {
            let Some(window) = weak.upgrade() else {
                return;
            };
            let id = id.to_string();
            if id.is_empty() {
                return;
            }
            if workspace.lock().expect("the workspace lock").trace_running {
                window.set_trace_history_message(
                    "A run is still in progress; stop it before replaying an older run.".into(),
                );
                return;
            }
            let address = slot.lock().expect("the address lock").address.clone();
            if address.is_empty() {
                window.set_trace_history_message("The hub is not ready yet.".into());
                return;
            }
            window.set_trace_history_message("Loading the stored run…".into());
            let weak = window.as_weak();
            let workspace = Arc::clone(&workspace);
            std::thread::spawn(move || {
                let outcome = block_on(hub::trace_run(&address, &id));
                let _ = slint::invoke_from_event_loop(move || {
                    let Some(window) = weak.upgrade() else {
                        return;
                    };
                    match outcome {
                        Ok(events) if !events.is_empty() => {
                            let applied = {
                                let mut state = workspace.lock().expect("the workspace lock");
                                if state.trace_running {
                                    false
                                } else {
                                    state.trace_replay_events = events;
                                    state.trace_replay = Some(0);
                                    true
                                }
                            };
                            if applied {
                                window.set_trace_history_open(false);
                                window.set_trace_history_message(slint::SharedString::default());
                                paint_trace(&window, &workspace);
                            } else {
                                window.set_trace_history_message(
                                    "A run started while loading; close the live run first.".into(),
                                );
                            }
                        }
                        Ok(_) => window
                            .set_trace_history_message("No stored events for that run.".into()),
                        Err(error) => {
                            window.set_trace_history_message(error.message().into());
                        }
                    }
                });
            });
        }
    });
}

/// The words of one said message in the current transcript, by source message index.
///
/// Tool-call rows are stored transcript metadata, not a message a person can copy or quote, so
/// they are refused even if a stale row ever reaches the callback.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn chat_message_text(workspace: &Arc<Mutex<Workspace>>, index: i32) -> Option<String> {
    let index = usize::try_from(index).ok()?;
    let state = workspace.lock().expect("the workspace lock");
    let bot = conversation_name(&state);
    let history = current_history(&state, &bot)?;
    let message = history.get(index)?;
    (message.role != transcript::CALL_ROLE).then(|| message.content.clone())
}

/// The code of one fenced block in a said message, by source message and block ordinal.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn chat_code_text(workspace: &Arc<Mutex<Workspace>>, index: i32, block: i32) -> Option<String> {
    let index = usize::try_from(index).ok()?;
    let block = usize::try_from(block).ok()?;
    let state = workspace.lock().expect("the workspace lock");
    let bot = conversation_name(&state);
    let history = current_history(&state, &bot)?;
    let message = history.get(index)?;
    if message.role == transcript::CALL_ROLE {
        return None;
    }
    match transcript::parse(&message.content).into_iter().nth(block)? {
        transcript::Block::Code { code, .. } => Some(code),
        _ => None,
    }
}

/// Wires Copy on a fenced code block: copy the code without its fence or language line.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn wire_chat_chat_copy_code(window: &AppWindow, workspace: &Arc<Mutex<Workspace>>) {
    window.on_chat_copy_code({
        let weak = window.as_weak();
        let workspace = Arc::clone(workspace);
        move |index, block| {
            let Some(window) = weak.upgrade() else {
                return;
            };
            let Some(text) = chat_code_text(&workspace, index, block) else {
                return;
            };
            match copy_to_clipboard(&text) {
                Ok(()) => window.set_chat_action_message("Copied code.".into()),
                Err(error) => {
                    window.set_chat_action_message(format!("Could not copy: {error}").into());
                }
            }
        }
    });
}

/// Wires Copy on a safe link block: copy the URL without opening it.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn wire_chat_chat_copy_link(window: &AppWindow) {
    window.on_chat_copy_link({
        let weak = window.as_weak();
        move |url| {
            let Some(window) = weak.upgrade() else {
                return;
            };
            let url = url.as_str();
            if !transcript::safe_link_url(url) {
                window.set_chat_action_message(
                    "Only HTTP, HTTPS, and mailto links can be copied.".into(),
                );
                return;
            }
            match copy_to_clipboard(url) {
                Ok(()) => window.set_chat_action_message("Copied link.".into()),
                Err(error) => {
                    window.set_chat_action_message(format!("Could not copy: {error}").into());
                }
            }
        }
    });
}

/// Wires Export conversation: writes the transcript the window holds as Markdown to a named file.
///
/// The export is a local file write of what the person can already read. It carries no hidden
/// instruction, no secret, and no tool result body: only the title, bot, role, messages, times,
/// and the compact tool steps.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn wire_chat_chat_export(window: &AppWindow, workspace: &Arc<Mutex<Workspace>>) {
    window.on_chat_export({
        let weak = window.as_weak();
        let workspace = Arc::clone(workspace);
        move |path| {
            let Some(window) = weak.upgrade() else {
                return;
            };
            let path = path.trim().to_owned();
            if path.is_empty() {
                window
                    .set_chat_export_message("Name a file to write the Markdown export to.".into());
                return;
            }
            let (bot, role, history) = {
                let state = workspace.lock().expect("the workspace lock");
                let bot = conversation_name(&state);
                let role = state
                    .bots
                    .get(state.selected)
                    .map(|bot| bot.role.clone())
                    .unwrap_or_default();
                let key = history_key(&state, &bot);
                let history = state.histories.get(&key).cloned().unwrap_or_default();
                (bot, role, history)
            };
            let said = history
                .iter()
                .filter(|message| message.role == "user" || message.role == "assistant")
                .count();
            if said == 0 {
                window.set_chat_export_message("Nothing to export yet.".into());
                return;
            }
            let title = window.get_chat_title().to_string();
            let markdown = transcript::conversation_markdown(&title, &bot, &role, &history);
            window.set_chat_export_message("Saving…".into());
            let weak = weak.clone();
            std::thread::spawn(move || {
                let outcome = std::fs::write(&path, markdown.as_bytes()).map_err(|error| {
                    aerie_core::AerieError::Invalid(format!("cannot write {path}: {error}"))
                });
                let _ = slint::invoke_from_event_loop(move || {
                    let Some(window) = weak.upgrade() else {
                        return;
                    };
                    match outcome {
                        Ok(()) => window.set_chat_export_message(
                            format!("Exported {said} message(s) to {path}").into(),
                        ),
                        Err(error) => window.set_chat_export_message(error.message().into()),
                    }
                });
            });
        }
    });
}

/// Search in-memory turns and a page of owner-scoped results. Ignore late responses.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn wire_chat_chat_search(
    window: &AppWindow,
    slot: &Arc<Mutex<Embedded>>,
    workspace: &Arc<Mutex<Workspace>>,
) {
    window.on_chat_search_requested({
        let weak = window.as_weak();
        let slot = Arc::clone(slot);
        let workspace = Arc::clone(workspace);
        move |query| {
            let Some(window) = weak.upgrade() else {
                return;
            };
            let query = query.trim().to_owned();
            let offset = window.get_search_offset();
            window.set_search_more(false);
            if query.is_empty() {
                workspace.lock().expect("workspace").search_generation += 1;
                window.set_chat_search_rows(slint::ModelRc::new(slint::VecModel::from(Vec::<
                    ChatSearchRow,
                >::new(
                ))));
                window.set_chat_search_message(slint::SharedString::default());
                return;
            }
            let (address, history, current_id, generation) = {
                let mut state = workspace.lock().expect("the workspace lock");
                state.search_generation += 1;
                let generation = state.search_generation;
                let bot = conversation_name(&state);
                let key = history_key(&state, &bot);
                let history = state.histories.get(&key).cloned().unwrap_or_default();
                let current_id = state.current.get(&bot).cloned().filter(|id| !id.is_empty());
                let address = slot.lock().expect("the address lock").address.clone();
                (address, history, current_id, generation)
            };
            window.set_chat_search_rows(Default::default());
            window.set_chat_search_message("Searching…".into());
            let weak = weak.clone();
            let workspace = Arc::clone(&workspace);
            std::thread::spawn(move || {
                let mut rows: Vec<ChatSearchRow> = Vec::new();
                let mut message = String::new();
                if offset == 0 {
                    for hit in transcript::search_messages(&history, &query)
                        .into_iter()
                        .take(20)
                    {
                        rows.push(ChatSearchRow {
                            title: "This conversation".into(),
                            detail: format!("{} · current", hit.role).into(),
                            excerpt: hit.excerpt.into(),
                            conversation: String::new().into(),
                            index: i32::try_from(hit.turn_index).unwrap_or(i32::MAX),
                        });
                    }
                }
                let local_count = rows.len();
                let mut more = false;
                if address.is_empty() {
                    message = "Only this conversation is available until the hub connects.".into();
                } else {
                    match block_on(hub::search_history(&address, &query, offset)) {
                        Ok(page) => {
                            more = page.more;
                            for hit in page.hits {
                                if current_id.as_deref() == Some(hit.id.as_str())
                                    && hit.ordinal >= 0
                                    && offset == 0
                                    && history.len() < 200
                                    && (hit.ordinal as usize) < history.len()
                                    && local_count > 0
                                    && local_count < 20
                                {
                                    continue;
                                }
                                rows.push(ChatSearchRow {
                                    title: hit.title.into(),
                                    detail: format!("{} · {}", hit.bot, hit.role).into(),
                                    excerpt: hit.excerpt.into(),
                                    conversation: hit.id.into(),
                                    index: hit.ordinal,
                                });
                            }
                        }
                        Err(error) => {
                            message = format!("Stored history unavailable. {}", error.message())
                        }
                    }
                }
                if rows.is_empty() && message.is_empty() {
                    message = format!("No matches for \"{query}\".");
                }
                let _ = slint::invoke_from_event_loop(move || {
                    let Some(window) = weak.upgrade() else {
                        return;
                    };
                    if workspace
                        .lock()
                        .expect("the workspace lock")
                        .search_generation
                        != generation
                    {
                        return;
                    }
                    if window.get_chat_search().trim() != query {
                        return;
                    }
                    window.set_search_more(more);
                    window.set_chat_search_rows(slint::ModelRc::new(slint::VecModel::from(rows)));
                    window.set_chat_search_message(message.into());
                });
            });
        }
    });
}

/// Opens one search result: a stored conversation, or the matching turn in the current transcript.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn wire_chat_chat_search_chosen(
    window: &AppWindow,
    slot: &Arc<Mutex<Embedded>>,
    workspace: &Arc<Mutex<Workspace>>,
) {
    window.on_chat_search_chosen({
        let weak = window.as_weak();
        let slot = Arc::clone(slot);
        let workspace = Arc::clone(workspace);
        move |conversation, index| {
            let Some(window) = weak.upgrade() else {
                return;
            };
            let id = conversation.to_string();
            if !id.is_empty() {
                open_conversation(&window, &slot, &workspace, id, usize::try_from(index).ok());
                return;
            }
            if let Ok(index) = usize::try_from(index) {
                let mut state = workspace.lock().expect("the workspace lock");
                state.chat_filter = Some(index);
            }
            paint_chat(&window, &workspace);
        }
    });
}

/// Connects the user-turn outline and its Show all control to the transcript filter.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn wire_chat_chat_outline(window: &AppWindow, workspace: &Arc<Mutex<Workspace>>) {
    window.on_chat_outline_chosen({
        let weak = window.as_weak();
        let workspace = Arc::clone(workspace);
        move |index| {
            let Some(window) = weak.upgrade() else {
                return;
            };
            if let Ok(index) = usize::try_from(index) {
                let mut state = workspace.lock().expect("the workspace lock");
                state.chat_filter = if state.chat_filter == Some(index) {
                    None
                } else {
                    Some(index)
                };
            }
            paint_chat(&window, &workspace);
        }
    });
    window.on_chat_filter_clear({
        let weak = window.as_weak();
        let workspace = Arc::clone(workspace);
        move || {
            let Some(window) = weak.upgrade() else {
                return;
            };
            workspace.lock().expect("the workspace lock").chat_filter = None;
            paint_chat(&window, &workspace);
        }
    });
}

/// Puts text on the desktop clipboard, reporting a failure rather than panicking without one.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn copy_to_clipboard(text: &str) -> std::result::Result<(), String> {
    let mut clipboard = arboard::Clipboard::new().map_err(|error| error.to_string())?;
    clipboard
        .set_text(text.to_owned())
        .map_err(|error| error.to_string())
}

/// Wires Copy on a transcript message: copy the source message to the clipboard.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn wire_chat_chat_copy(window: &AppWindow, workspace: &Arc<Mutex<Workspace>>) {
    window.on_chat_copy({
        let weak = window.as_weak();
        let workspace = Arc::clone(workspace);
        move |index| {
            let Some(window) = weak.upgrade() else {
                return;
            };
            let Some(text) = chat_message_text(&workspace, index) else {
                return;
            };
            match copy_to_clipboard(&text) {
                Ok(()) => window.set_chat_action_message("Copied.".into()),
                Err(error) => {
                    window.set_chat_action_message(format!("Could not copy: {error}").into());
                }
            }
        }
    });
}

/// Wires Quote on a transcript message: put the source message text into the composer.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn wire_chat_chat_quote(window: &AppWindow, workspace: &Arc<Mutex<Workspace>>) {
    window.on_chat_quote({
        let weak = window.as_weak();
        let workspace = Arc::clone(workspace);
        move |index| {
            let Some(window) = weak.upgrade() else {
                return;
            };
            let Some(text) = chat_message_text(&workspace, index) else {
                return;
            };
            let quote = text
                .lines()
                .map(|line| format!("> {line}"))
                .collect::<Vec<_>>()
                .join("\n");
            let draft = window.get_chat_prompt();
            let separator = if draft.is_empty() { "" } else { "\n" };
            window.set_chat_prompt(format!("{draft}{separator}{quote}\n").into());
            window.set_chat_action_message("Quoted in the composer.".into());
        }
    });
}

/// Wires "Open bot thread" on a transcript row: select its sender and show that mailbox thread.
///
/// The row only offers the action when its sender and thread map to a real loaded thread. The
/// callback selects the bot, opens Context -> Messages, fetches the thread's complete history, and
/// makes that thread active. The thread is transparent and readable in full; a reply is composed as
/// the person.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn wire_chat_chat_open_thread(
    window: &AppWindow,
    slot: &Arc<Mutex<Embedded>>,
    workspace: &Arc<Mutex<Workspace>>,
) {
    window.on_chat_open_bot_thread({
        let weak = window.as_weak();
        let slot = Arc::clone(slot);
        let workspace = Arc::clone(workspace);
        move |sender, thread| {
            let Some(window) = weak.upgrade() else {
                return;
            };
            let sender = sender.to_string();
            let thread = thread.to_string();
            let index = {
                let state = workspace.lock().expect("the workspace lock");
                let bots: Vec<String> = state.bots.iter().map(|bot| bot.name.clone()).collect();
                if open_bot_thread_target(&sender, &thread, &bots, &state.mailbox).is_none() {
                    return;
                }
                state
                    .bots
                    .iter()
                    .position(|candidate| candidate.name == sender)
            };
            let Some(index) = index else {
                return;
            };
            {
                let mut state = workspace.lock().expect("the workspace lock");
                state.mailbox_thread = thread.clone();
                state.mailbox_expanded_thread = thread.clone();
                state.mailbox_expanded = true;
            }
            window.set_context_visible(true);
            window.set_context_tab(3);
            window.invoke_bot_chosen(i32::try_from(index).unwrap_or(0));
            // If the bot switch restored a different active thread, choose the requested one again
            // when it is present in the freshly loaded filtered view.
            {
                let state = workspace.lock().expect("the workspace lock");
                let present = state
                    .mailbox
                    .iter()
                    .any(|message| message.thread_id == thread);
                if present {
                    drop(state);
                    let address = slot.lock().expect("the address lock").address.clone();
                    if !address.is_empty() {
                        load_thread_history(&address, &workspace, &thread);
                    }
                    let mut state = workspace.lock().expect("the workspace lock");
                    state.mailbox_thread = thread.clone();
                    state.mailbox_expanded_thread = thread;
                    state.mailbox_expanded = true;
                    drop(state);
                    paint_messages(&window, &workspace);
                    mark_active_thread_read(&window, &slot, &workspace);
                }
            }
        }
    });
}

#[allow(unused_variables)]
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn wire_chat_chat_send(
    window: &AppWindow,
    slot: &Arc<Mutex<Embedded>>,
    workspace: &Arc<Mutex<Workspace>>,
) {
    window.on_chat_send({
        let weak = window.as_weak();
        let slot = Arc::clone(slot);
        let workspace = Arc::clone(workspace);
        move |prompt| {
            send_chat(
                weak.clone(),
                Arc::clone(&slot),
                Arc::clone(&workspace),
                prompt,
            )
        }
    });
}

#[allow(unused_variables)]
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn wire_chat_chat_new(
    window: &AppWindow,
    slot: &Arc<Mutex<Embedded>>,
    workspace: &Arc<Mutex<Workspace>>,
) {
    window.on_chat_new({
        let weak = window.as_weak();
        let slot = Arc::clone(slot);
        let workspace = Arc::clone(workspace);
        move || {
            let Some(window) = weak.upgrade() else {
                return;
            };
            let (address, bot, unsaved) = {
                let state = workspace.lock().expect("the workspace lock");
                let bot = conversation_name(&state);
                let unsaved = state
                    .histories
                    .get(&conversation::key(&bot, None))
                    .is_some_and(|history| !history.is_empty());
                (
                    slot.lock().expect("the address lock").address.clone(),
                    bot,
                    unsaved,
                )
            };
            if address.is_empty() {
                window.set_chat_message("the hub is not ready yet".into());
                return;
            }
            // A transcript the hub has not accepted yet is the one case where starting another
            // conversation would hide work that is not stored. Say so instead of losing it.
            if unsaved {
                window.set_chat_message(
                    "this conversation is not stored yet; send one more message or wait for the hub"
                        .into(),
                );
                return;
            }
            let weak = weak.clone();
            let workspace = Arc::clone(&workspace);
            std::thread::spawn(move || {
                let outcome = block_on(hub::new_conversation(&address, &bot, ""));
                let _ = slint::invoke_from_event_loop(move || {
                    let Some(window) = weak.upgrade() else {
                        return;
                    };
                    match outcome {
                        Ok(row) => {
                            {
                                let mut state = workspace.lock().expect("the workspace lock");
                                state.current.insert(bot.clone(), row.id.clone());
                                state.titles.insert(row.id.clone(), row.title.clone());
                                state
                                    .histories
                                    .insert(conversation::key(&bot, Some(&row.id)), Vec::new());
                                state.chat_filter = None;
                            }
                            window.set_chat_history_open(false);
                            window.set_chat_message(slint::SharedString::default());
                            paint_chat(&window, &workspace);
                            paint_context(&window, &workspace);
                            paint_history(&window, &address, &bot);
                        }
                        Err(error) => window.set_chat_message(error.message().into()),
                    }
                });
            });
        }
    });
}

#[allow(unused_variables)]
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn wire_chat_chat_history_toggle(
    window: &AppWindow,
    slot: &Arc<Mutex<Embedded>>,
    workspace: &Arc<Mutex<Workspace>>,
) {
    window.on_chat_history_toggle({
        let weak = window.as_weak();
        let slot = Arc::clone(slot);
        let workspace = Arc::clone(workspace);
        move || {
            let Some(window) = weak.upgrade() else {
                return;
            };
            let open = !window.get_chat_history_open();
            window.set_chat_history_open(open);
            if open {
                let (address, bot) = {
                    let state = workspace.lock().expect("the workspace lock");
                    (
                        slot.lock().expect("the address lock").address.clone(),
                        conversation_name(&state),
                    )
                };
                paint_history(&window, &address, &bot);
            }
        }
    });
}

#[allow(unused_variables)]
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn wire_chat_chat_history_chosen(
    window: &AppWindow,
    slot: &Arc<Mutex<Embedded>>,
    workspace: &Arc<Mutex<Workspace>>,
) {
    window.on_chat_history_chosen({
        let weak = window.as_weak();
        let slot = Arc::clone(slot);
        let workspace = Arc::clone(workspace);
        move |id| {
            let Some(window) = weak.upgrade() else {
                return;
            };
            let id = id.to_string();
            if id.is_empty() {
                return;
            }
            open_conversation(&window, &slot, &workspace, id, None);
        }
    });
}

#[allow(unused_variables)]
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn wire_chat_chat_stop(
    window: &AppWindow,
    slot: &Arc<Mutex<Embedded>>,
    workspace: &Arc<Mutex<Workspace>>,
) {
    window.on_chat_stop({
        let weak = window.as_weak();
        let slot = Arc::clone(slot);
        move || {
            let Some(window) = weak.upgrade() else {
                return;
            };
            if !window.get_chat_busy() {
                return;
            }
            let address = slot.lock().expect("the address lock").address.clone();
            stop_chat(weak.clone(), address);
        }
    });
}

/// Asks the hub to stop the running turn, retrying briefly while it publishes its token.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn stop_chat(weak: slint::Weak<AppWindow>, address: String) {
    std::thread::spawn(move || {
        // The request can reach the hub in the moment between the window setting busy and the turn
        // publishing its token. A short retry closes that race instead of answering "nothing is
        // running" for a turn the person can see.
        let mut stopped = false;
        for _ in 0..10 {
            match block_on(hub::cancel(&address)) {
                Ok(true) => {
                    stopped = true;
                    break;
                }
                Ok(false) => {
                    std::thread::sleep(std::time::Duration::from_millis(100));
                }
                Err(error) => {
                    let _ = slint::invoke_from_event_loop(move || {
                        if let Some(window) = weak.upgrade() {
                            window.set_chat_message(
                                format!("could not stop the reply: {}", error.message()).into(),
                            );
                        }
                    });
                    return;
                }
            }
        }
        if !stopped {
            return;
        }
        let _ = slint::invoke_from_event_loop(move || {
            if let Some(window) = weak.upgrade() {
                // The transcript says "Stopped" when the turn returns; until then the run line says
                // what the click did, so the control never looks inert.
                window.set_chat_message("Stopping…".into());
            }
        });
    });
}

/// Wires the retry of the last answer.
#[allow(unused_variables)]
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn wire_chat_chat_retry(
    window: &AppWindow,
    slot: &Arc<Mutex<Embedded>>,
    workspace: &Arc<Mutex<Workspace>>,
) {
    window.on_chat_branch({
        let weak = window.as_weak();
        let slot = slot.clone();
        let workspace = workspace.clone();
        move |index| {
            if let Some(w) = weak.upgrade()
                && let Ok(index) = usize::try_from(index)
            {
                branch_chat(&w, &slot, &workspace, Some(index));
            }
        }
    });
    window.on_chat_retry({
        let weak = window.as_weak();
        let slot = Arc::clone(slot);
        let workspace = Arc::clone(workspace);
        move || {
            let Some(window) = weak.upgrade() else {
                return;
            };
            if !branch_chat(&window, &slot, &workspace, None) {
                return;
            }
            retry_chat(
                window,
                weak.clone(),
                Arc::clone(&slot),
                Arc::clone(&workspace),
            );
        }
    });
}

/// Branch only stored user/assistant rows. A provider failure or abandoned edit cannot
/// destroy the old answer. Activity records and permission decisions stay with their run.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn branch_chat(
    w: &AppWindow,
    slot: &Arc<Mutex<Embedded>>,
    ws: &Arc<Mutex<Workspace>>,
    at: Option<usize>,
) -> bool {
    if w.get_chat_busy() || waiting_for_project(w) {
        return false;
    }
    let address = slot.lock().expect("address").address.clone();
    let (bot, id, source, history, request) = {
        let s = ws.lock().expect("workspace");
        let bot = conversation_name(&s);
        let Some(id) = s.current.get(&bot).cloned() else {
            w.set_chat_message("Save the conversation before creating a branch.".into());
            return false;
        };
        let key = history_key(&s, &bot);
        let Some(history) = s.histories.get(&key) else {
            return false;
        };
        (
            bot,
            id,
            key.clone(),
            history.clone(),
            s.last_requests.get(&key).cloned(),
        )
    };
    let (keep, prompt) = match at {
        None if request.is_some() && history.last().is_some_and(|m| m.role == "assistant") => {
            (history.len(), None)
        }
        Some(i) if i < history.len() && history[i].role == "user" => {
            (i, Some(history[i].content.clone()))
        }
        Some(i) if i < history.len() && history[i].role == "assistant" => (i + 1, None),
        _ => return false,
    };
    let visible = |m: &&hub::ChatMessage| m.role == "user" || m.role == "assistant";
    let omitted = history[keep..].iter().filter(visible).count();
    let expected = history.iter().filter(visible).count();
    let branch = match block_on(hub::branch(&address, &id, omitted, expected)) {
        Ok(row) if !row.id.is_empty() => row,
        _ => {
            w.set_chat_message(
                "Could not verify the saved transcript. Reopen the conversation before branching."
                    .into(),
            );
            return false;
        }
    };
    let key = conversation::key(&bot, Some(&branch.id));
    let model = w.get_chat_model();
    {
        let mut s = ws.lock().expect("workspace");
        if s.shown != source {
            return false;
        }
        s.titles.insert(branch.id.clone(), branch.title);
        s.current.insert(bot, branch.id);
        s.histories.insert(key.clone(), history[..keep].to_vec());
        if at.is_none()
            && let Some(request) = request
        {
            s.last_requests.insert(key, request);
        }
    }
    paint_chat(w, ws);
    w.set_chat_model(model);
    if let Some(text) = prompt {
        w.set_chat_prompt(text.into());
        w.set_chat_action_message("Editing a copy. Reattach any files before sending.".into());
    }
    paint_context(w, ws);
    paint_history(w, &address, "");
    true
}

/// Asks the last question again, in place of the answer the transcript ends on.
///
/// A retry is a replacement, not a second question: the conversation is re-sent up to the question,
/// and the new answer takes the old one's place in the window and in the hub. A turn that is still
/// running, a transcript that does not end on an answer, and a request whose words were never kept
/// all do nothing rather than invent a retry.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn retry_chat(
    window: AppWindow,
    weak: slint::Weak<AppWindow>,
    slot: Arc<Mutex<Embedded>>,
    workspace: Arc<Mutex<Workspace>>,
) {
    if window.get_chat_busy() || waiting_for_project(&window) {
        return;
    }
    let bot = {
        let state = workspace.lock().expect("the workspace lock");
        conversation_name(&state)
    };
    let address = slot.lock().expect("the address lock").address.clone();
    let (key, request, stored, model, instructions, thread_id) = {
        let state = workspace.lock().expect("the workspace lock");
        let key = history_key(&state, &bot);
        let thread_id = mailbox_thread_for_bot(&state, &bot);
        let answered = state.histories.get(&key).is_some_and(|history| {
            history
                .last()
                .is_some_and(|message| message.role == "assistant")
        });
        if !answered {
            return;
        }
        let Some(request) = state.last_requests.get(&key).cloned() else {
            return;
        };
        let stored = state.current.get(&bot).filter(|id| !id.is_empty()).cloned();
        let model = window
            .get_chat_model()
            .try_into()
            .ok()
            .and_then(|index: usize| state.models.get(index).cloned())
            .filter(|name| name != AUTO_LABEL);
        let instructions = state
            .bots
            .get(state.selected)
            .map(|bot| bot.instructions.trim().to_owned())
            .filter(|instructions| !instructions.is_empty());
        (key, request, stored, model, instructions, thread_id)
    };
    begin_chat_turn(
        &window,
        ChatTurn {
            project: window.get_shared_folder().to_string(),
            weak,
            slot,
            workspace,
            address,
            files: request.files,
            model,
            bot,
            stored,
            shown: request.text.clone(),
            text: request.text,
            key,
            instructions,
            thread_id,
            retry: true,
        },
    );
}

/// Watches one access request and retries the paused turn when it is allowed.
///
/// The poll is slow (every ten seconds) and stops on the first decision: allowed, denied, or
/// expired. It holds no copy of a conversation beyond the paused answer's own words, and a
/// transcript that moved on is left alone rather than retried under a different question.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn watch_collaboration(
    weak: slint::Weak<AppWindow>,
    slot: Arc<Mutex<Embedded>>,
    workspace: Arc<Mutex<Workspace>>,
    pending: PendingResume,
) {
    std::thread::spawn(move || {
        loop {
            std::thread::sleep(std::time::Duration::from_secs(10));
            let Some(state) = decided_request(&slot, &pending.request) else {
                continue;
            };
            let weak = weak.clone();
            let slot = Arc::clone(&slot);
            let workspace = Arc::clone(&workspace);
            let pending = pending.clone();
            let _ = slint::invoke_from_event_loop(move || {
                let Some(window) = weak.upgrade() else {
                    return;
                };
                resume_paused(window, weak, slot, workspace, pending, &state);
            });
            return;
        }
    });
}

/// The decision on one request, or `None` while it is open, absent, or unreadable.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn decided_request(slot: &Arc<Mutex<Embedded>>, request: &str) -> Option<String> {
    let address = slot.lock().expect("the address lock").address.clone();
    if address.is_empty() {
        return None;
    }
    let rows = block_on(hub::access_requests(&address)).ok()?;
    let row = rows.iter().find(|row| row.id == request)?;
    (row.state != "open").then(|| row.state.clone())
}

/// Retries the pause when it is allowed, or says why it will not resume.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn resume_paused(
    window: AppWindow,
    weak: slint::Weak<AppWindow>,
    slot: Arc<Mutex<Embedded>>,
    workspace: Arc<Mutex<Workspace>>,
    pending: PendingResume,
    state: &str,
) {
    let current = workspace.lock().expect("the workspace lock").resume.take();
    if current.as_ref().map(|current| &current.request) != Some(&pending.request) {
        return;
    }
    if state != "allowed" {
        window.set_chat_message(
            format!(
                "{} did not allow {}; the request is {state}.",
                pending.target, pending.provider
            )
            .into(),
        );
        paint_chat(&window, &workspace);
        return;
    }
    // The answer resumes the turn that paused, and only that one: a conversation that moved on
    // is left as the person left it.
    let still_waiting = workspace
        .lock()
        .expect("the workspace lock")
        .histories
        .get(&pending.key)
        .and_then(|history| history.last())
        .is_some_and(|message| message.role == "assistant" && message.content == pending.reply);
    if !still_waiting {
        paint_chat(&window, &workspace);
        return;
    }
    window.set_chat_message("Access allowed; asking the same question again…".into());
    retry_chat(window, weak, slot, workspace);
}

#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn waiting_for_project(window: &AppWindow) -> bool {
    if window.get_shared_folder().is_empty() || window.get_tools_ready() {
        return false;
    }
    window.set_chat_message(
        "Waiting for folder access. Send again when connected, or stop sharing to chat without it."
            .into(),
    );
    true
}

#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn offer_folder(window: &AppWindow, text: &str) -> bool {
    // Only the person's outgoing draft may suggest a project. Never grant from chat text.
    if window.get_shared_folder().is_empty()
        && !window.get_tools_status().is_empty()
        && window.get_chat_prompt().trim() == text
        && let Some(path) = agent::project_hint(text)
        && window.get_folder_input().as_str() != path
    {
        window.set_folder_input(path.into());
        window.set_folder_note(
            "Review folder access, or cancel and send again without sharing.".into(),
        );
        window.set_tools_open(true);
        return true;
    }
    false
}

#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn send_chat(
    weak: slint::Weak<AppWindow>,
    slot: Arc<Mutex<Embedded>>,
    workspace: Arc<Mutex<Workspace>>,
    prompt: slint::SharedString,
) {
    let text = prompt.trim().to_owned();
    if text.is_empty() {
        return;
    }
    let Some(window) = weak.upgrade() else {
        return;
    };
    if waiting_for_project(&window) || offer_folder(&window, &text) {
        return;
    }
    {
        let s = workspace.lock().expect("workspace");
        if s.files.iter().any(|f| f.png.is_some()) {
            let selected = usize::try_from(window.get_chat_model())
                .ok()
                .and_then(|i| s.models.get(i));
            if !selected.is_some_and(|name| {
                s.fit
                    .as_ref()
                    .is_some_and(|fit| hub::supports_vision(fit, name))
            }) {
                window.set_chat_file_message(
                    "Choose a vision model or remove the image before sending.".into(),
                );
                return;
            }
        }
    }
    let bot_name = conversation_name(&workspace.lock().expect("workspace"));
    if window.get_chat_busy() {
        composer::queue(&window, &workspace, text);
        return;
    }
    let request = composer::capture(&window, &workspace.lock().expect("workspace"), text);
    submit(&window, slot, workspace, bot_name, request, true);
}

#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn submit(
    window: &AppWindow,
    slot: Arc<Mutex<Embedded>>,
    workspace: Arc<Mutex<Workspace>>,
    bot_name: String,
    request: composer::Request,
    manual: bool,
) {
    let weak = window.as_weak();
    let text = request.text;
    // A stored conversation is created before the first turn, so the transcript the person is about
    // to see has a row to be written to. A hub that is not ready leaves the transcript in memory and
    // says so once; it does not throw the message away.
    let address = slot.lock().expect("the address lock").address.clone();
    let stored = ensure_conversation(&address, &bot_name, window, &workspace);
    let (files, model, instructions, thread_id) = {
        let state = workspace.lock().expect("workspace");
        let bot = state.bots.get(state.selected);
        let model = request.model;
        let instructions = bot
            .map(|bot| bot.instructions.trim().to_owned())
            .filter(|instructions| !instructions.is_empty());
        let thread_id = mailbox_thread_for_bot(&state, &bot_name);
        (request.files, model, instructions, thread_id)
    };
    let shown = if files.is_empty() {
        text.clone()
    } else {
        format!(
            "{text}\n\n{}",
            files
                .iter()
                .map(|file| format!("attached: {}", file.name))
                .collect::<Vec<_>>()
                .join(", ")
        )
    };
    // The turn goes into the selected bot's conversation: two bots are two conversations, and
    // neither is sent to the other.
    let bot = bot_name;
    let key = conversation::key(&bot, stored.as_deref());
    {
        let mut state = workspace.lock().expect("the workspace lock");
        if manual {
            state.files.clear();
            state.composer.revision += 1;
            window.set_chat_prompt(slint::SharedString::default());
        }
        // What a retry asks is what was asked, not the transcript's rendering of it: the words and
        // the files, kept before the attachment note was folded into the visible message.
        state.last_requests.insert(
            key.clone(),
            LastRequest {
                text: text.clone(),
                files: files.clone(),
            },
        );
        state
            .histories
            .entry(key.clone())
            .or_default()
            .push(hub::ChatMessage {
                role: "user",
                content: shown.clone(),
                sender: String::new(),
                thread_id: String::new(),
                created_at: aerie_core::now_unix(),
            });
    }
    begin_chat_turn(
        window,
        ChatTurn {
            project: window.get_shared_folder().to_string(),
            weak,
            slot,
            workspace,
            address,
            files,
            model,
            bot,
            stored,
            shown,
            text,
            key,
            instructions,
            thread_id,
            retry: false,
        },
    );
}

/// Starts one turn: clears the composer, marks the window busy, and opens the trace.
///
/// A send and a retry both come through here, so the run line, the busy slot, and the trace are the
/// same for the answer that is asked twice as for the question that was typed.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn begin_chat_turn(window: &AppWindow, mut turn: ChatTurn) {
    let project = window.get_shared_folder();
    if !project.is_empty() {
        let instructions = turn.instructions.get_or_insert_with(String::new);
        instructions.push_str(&format!(
            "\nThe user has shared a project in this session. Its absolute container path is {project:?}. Use the run tool with this path as a separate argument to commands such as ls or cat. The file tools are workspace-relative. Do not use run_host for this project."
        ));
    }
    window.set_chat_message(slint::SharedString::default());
    window.set_chat_busy(true);
    window.set_chat_elapsed(0);
    paint_chat(window, &turn.workspace);
    paint_context(window, &turn.workspace);
    paint_files(window, &turn.workspace);
    window.set_chat_file_message(slint::SharedString::default());

    // Establish the trace before the request leaves. Event ids are monotonic, so the highest id
    // already present is the line between "before this turn" and "part of it". If the typed feed
    // is unavailable, the audit row baseline is the fallback; a failed read leaves zero, so the
    // trace is then only the prompt and the answer, never a guess.
    let (from_events, since) = match block_on(hub::trace(&turn.address, 0)) {
        Ok(page) => (
            true,
            page.events.iter().map(|event| event.id).max().unwrap_or(0),
        ),
        Err(_) => (false, 0),
    };
    let audit_baseline = block_on(hub::audit(&turn.address))
        .map(|events| events.iter().map(|event| event.id).max().unwrap_or(0))
        .unwrap_or(0);
    {
        let mut state = turn.workspace.lock().expect("the workspace lock");
        state.trace.clear();
        state.trace_running = true;
        state.trace_baseline = audit_baseline;
        state.trace_since = since;
        state.trace_run.clear();
        state.trace_events.clear();
        state.trace_replay_events.clear();
        state.trace_live_answer.clear();
        state.trace_replay = None;
        state.trace_from_events = from_events;
        state.trace_message.clear();
        state.trace.push(TraceStep {
            id: 0,
            label: "You".to_owned(),
            detail: turn.text.clone(),
            state: "done".to_owned(),
        });
        state.trace.push(TraceStep {
            id: 0,
            label: turn.bot.clone(),
            detail: "working".to_owned(),
            state: "live".to_owned(),
        });
    }
    paint_trace(window, &turn.workspace);
    spawn_trace_poll(window, turn.address.clone(), Arc::clone(&turn.workspace));
    std::thread::spawn(move || run_chat_turn(turn));
}

/// Everything one sent turn needs after the composer is cleared.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
struct ChatTurn {
    project: String,
    weak: slint::Weak<AppWindow>,
    slot: Arc<Mutex<Embedded>>,
    workspace: Arc<Mutex<Workspace>>,
    address: String,
    files: Vec<attach::Attachment>,
    model: Option<String>,
    bot: String,
    stored: Option<String>,
    shown: String,
    text: String,
    key: String,
    instructions: Option<String>,
    /// The mailbox thread this turn belongs to, or empty when there is none.
    thread_id: String,
    /// Ask again and replace the answer this transcript ends on, instead of adding a turn.
    retry: bool,
}

/// Asks the hub one turn, stores it when it finished, then applies it on the window's thread.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn run_chat_turn(turn: ChatTurn) {
    let mut messages = turn
        .workspace
        .lock()
        .expect("the workspace lock")
        .histories
        .get(&turn.key)
        .cloned()
        .unwrap_or_default();
    // A bot's instructions are the system message it answers under. They are sent and not stored in
    // the transcript: the conversation a person reads is what was said, and the instructions are not
    // a turn.
    if let Some(instructions) = &turn.instructions {
        messages.insert(
            0,
            hub::ChatMessage {
                role: "system",
                content: instructions.clone(),
                sender: String::new(),
                thread_id: String::new(),
                created_at: 0,
            },
        );
    }
    // What a call line says is the window's summary of work the model already has as a tool result
    // of its own turn. Sending it again would tell the model twice, and the second telling would be
    // in a role the provider does not accept.
    messages.retain(|message| message.role != transcript::CALL_ROLE);
    // A retry asks the same question, so the answer being replaced is not part of the request: the
    // model would otherwise read its own last reply and refine it instead of answering again.
    let sent = if turn.retry {
        messages.truncate(transcript::last_answer_start(&messages));
        messages
    } else {
        messages
    };
    let outcome = block_on(hub::chat_in(
        &turn.address,
        &sent,
        &turn.files,
        turn.model.as_deref(),
        &turn.bot,
        turn.stored.as_deref().unwrap_or_default(),
    ));
    // A finished exchange is the stored turn, and only a finished one. A provider failure leaves
    // nothing here to be read back as an answer the model never gave.
    let mut stored_title: Option<String> = None;
    if let (Ok(reply), Some(id)) = (&outcome, turn.stored.as_deref()) {
        if turn.retry {
            // The stored answer takes the new one's place. A conversation whose answer the hub no
            // longer has is appended to rather than left without the reply the person can see.
            let replaced = block_on(hub::replace_last_answer_with(
                &turn.address,
                id,
                &reply.content,
                &turn.bot,
                &turn.thread_id,
            ))
            .unwrap_or(false);
            if !replaced
                && let Err(error) = block_on(hub::append_turn_with(
                    &turn.address,
                    id,
                    "assistant",
                    &reply.content,
                    &turn.bot,
                    &turn.thread_id,
                ))
            {
                tracing::warn!(%error, "cannot store the reply");
            }
        } else {
            let mut question_stored = false;
            match block_on(hub::append_turn_with(
                &turn.address,
                id,
                "user",
                &turn.shown,
                "",
                "",
            )) {
                Ok(title) => {
                    question_stored = true;
                    stored_title = title;
                }
                Err(error) => tracing::warn!(%error, "cannot store the question"),
            }
            if question_stored {
                match block_on(hub::append_turn_with(
                    &turn.address,
                    id,
                    "assistant",
                    &reply.content,
                    &turn.bot,
                    &turn.thread_id,
                )) {
                    Ok(Some(title)) if stored_title.is_none() => stored_title = Some(title),
                    Ok(_) => {}
                    Err(error) => tracing::warn!(%error, "cannot store the reply"),
                }
            }
        }
    }
    if let (Some(id), Some(title)) = (turn.stored.as_deref(), stored_title) {
        let mut state = turn.workspace.lock().expect("the workspace lock");
        state.titles.insert(id.to_owned(), title);
    }
    let weak = turn.weak.clone();
    let _ = slint::invoke_from_event_loop(move || {
        let Some(window) = weak.upgrade() else {
            return;
        };
        apply_chat_turn(&window, turn, outcome);
    });
}

/// Draws a finished turn, stops the trace, and drains the queue unless the person stopped it.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn apply_chat_turn(
    window: &AppWindow,
    turn: ChatTurn,
    outcome: std::result::Result<hub::Reply, aerie_core::AerieError>,
) {
    let end = turn_end(&outcome);
    record_finished_turn(
        &turn.workspace,
        &turn.key,
        &turn.bot,
        &turn.thread_id,
        turn.retry,
        end,
        &outcome,
    );
    window.set_chat_busy(false);
    if end != TurnEnd::Replied {
        composer::pause(&turn.workspace, &turn.key);
    }
    // One final read closes the race between the hub writing `run.finished` and the poller
    // stopping, so the stored event list can be replayed to the end.
    let _ = poll_trace_data(&turn.address, &turn.workspace);
    finish_trace(&turn.workspace, &turn.bot, end);
    paint_trace(window, &turn.workspace);
    if let Err(error) = &outcome
        && end == TurnEnd::Failed
        && !turn.retry
    {
        composer::failed(&turn, error.message().to_string());
    }
    if turn.workspace.lock().expect("workspace").shown == turn.key {
        show_turn_end(window, end, &outcome);
    }
    // A paused turn is watched, not left for the person to poll: the window checks the request and
    // retries the same question as soon as the owner allows it. Nothing is retried if the
    // conversation moved on before the answer arrived.
    if let Ok(reply) = &outcome
        && let Some(pause) = &reply.collaboration
    {
        let pending = PendingResume {
            key: turn.key.clone(),
            reply: reply.content.clone(),
            request: pause.request.clone(),
            target: pause.target.clone(),
            provider: pause.provider.clone(),
        };
        turn.workspace.lock().expect("the workspace lock").resume = Some(pending.clone());
        window.set_chat_message(
            format!(
                "Waiting for {} to allow {} · this answer resumes by itself",
                pause.target, pause.provider
            )
            .into(),
        );
        watch_collaboration(
            turn.weak.clone(),
            Arc::clone(&turn.slot),
            Arc::clone(&turn.workspace),
            pending,
        );
    }
    paint_chat(window, &turn.workspace);
    paint_context(window, &turn.workspace);
    if end == TurnEnd::Replied {
        paint_history(window, &turn.address, &turn.bot);
    }
    // A turn may have delegated subtasks; the tree is read again so they appear under the answer
    // without the person switching tabs to force a redraw.
    load_subtasks(window, &turn.slot, &turn.workspace);
    if end == TurnEnd::Replied
        && outcome
            .as_ref()
            .is_ok_and(|reply| reply.collaboration.is_none())
    {
        composer::advance(window, &turn.slot, &turn.workspace, &turn.key);
    }
}

/// Applies what a finished turn said to the transcript it belongs to.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn record_finished_turn(
    workspace: &Arc<Mutex<Workspace>>,
    key: &str,
    bot: &str,
    thread_id: &str,
    retry: bool,
    end: TurnEnd,
    outcome: &std::result::Result<hub::Reply, aerie_core::AerieError>,
) {
    let mut state = workspace.lock().expect("the workspace lock");
    let history = state.histories.entry(key.to_owned()).or_default();
    match outcome {
        // The reply is part of the conversation, so the next prompt sends what the provider just
        // said as well as what the person did.
        Ok(reply) => {
            // A retry replaces the answer the transcript ends on; everything the old answer added —
            // its calls and its words — goes, and the new answer takes its place.
            if retry {
                let start = transcript::last_answer_start(history);
                history.truncate(start);
            }
            // What it did goes into the transcript **before** what it said, in the order it
            // happened: a person reading a conversation should see the work and then the answer.
            for call in &reply.calls {
                // The whole step, not a line: the row can be drawn folded or whole, and a line cut
                // here could never be opened again.
                history.push(hub::ChatMessage {
                    role: transcript::CALL_ROLE,
                    content: transcript::encode(&transcript::Step {
                        tool: call.tool.clone(),
                        action: call.action.clone(),
                        decision: call.decision.clone(),
                    }),
                    sender: String::new(),
                    thread_id: String::new(),
                    created_at: 0,
                });
            }
            history.push(hub::ChatMessage {
                role: "assistant",
                content: reply.content.clone(),
                sender: bot.to_owned(),
                thread_id: thread_id.to_owned(),
                created_at: aerie_core::now_unix(),
            });
        }
        // A refusal is not a turn: the question leaves the transcript so the conversation is not
        // advanced by an error. A **stop** is different: the person did ask, so the prompt stays
        // visible and no assistant reply is invented for it. A failed retry keeps the answer it was
        // replacing, because the person can still read it.
        Err(_) => {
            if !retry && end != TurnEnd::Stopped {
                history.pop();
            }
        }
    }
}

/// Ends the run trace with the word the turn ended on.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn finish_trace(workspace: &Arc<Mutex<Workspace>>, bot: &str, end: TurnEnd) {
    let mut state = workspace.lock().expect("the workspace lock");
    state.trace_running = false;
    state.trace_replay = None;
    state.trace_replay_events.clear();
    let live_answer = state.trace_live_answer.clone();
    let (detail, state_word) = match end {
        TurnEnd::Replied => (
            if live_answer.is_empty() {
                "reply received".to_owned()
            } else {
                live_answer
            },
            "done",
        ),
        TurnEnd::Stopped => ("stopped by you".to_owned(), "cancelled"),
        TurnEnd::Failed => ("the reply did not arrive".to_owned(), "failed"),
    };
    if let Some(step) = state
        .trace
        .iter_mut()
        .rev()
        .find(|step| step.state == "live")
    {
        step.detail = detail;
        step.state = state_word.to_owned();
    } else if !state.trace.last().is_some_and(|step| {
        step.label != "You" && matches!(step.state.as_str(), "done" | "failed" | "cancelled")
    }) {
        state.trace.push(TraceStep {
            id: 0,
            label: bot.to_owned(),
            detail,
            state: state_word.to_owned(),
        });
    }
}

/// Says what the end of the turn means in the composer's message slot.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn show_turn_end(
    window: &AppWindow,
    end: TurnEnd,
    outcome: &std::result::Result<hub::Reply, aerie_core::AerieError>,
) {
    match end {
        TurnEnd::Stopped => {
            // One line, in the composer's message slot. The prompt is already in the transcript, so
            // restoring it to the box would ask it twice.
            let waiting = window.get_chat_queued();
            window.set_chat_message(
                if waiting > 0 {
                    format!("Stopped · {waiting} message(s) still waiting; use Resume to send")
                } else {
                    "Stopped".to_owned()
                }
                .into(),
            );
        }
        TurnEnd::Failed => {
            if let Err(error) = outcome {
                window.set_chat_message(error.message().into());
            }
        }
        TurnEnd::Replied => {}
    }
}

#[cfg(not(any(target_os = "android", target_os = "ios")))]
/// The end of the turn, as the composer and the trace draw it.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum TurnEnd {
    /// The model answered.
    Replied,
    /// The person stopped the turn.
    Stopped,
    /// The hub refused it or the request failed.
    Failed,
}

#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn turn_end(outcome: &std::result::Result<hub::Reply, aerie_core::AerieError>) -> TurnEnd {
    match outcome {
        Ok(_) => TurnEnd::Replied,
        Err(aerie_core::AerieError::Cancelled(_)) => TurnEnd::Stopped,
        Err(_) => TurnEnd::Failed,
    }
}

/// Draws the context meter: the estimated tokens the conversation holds, and its window when the
/// installation has stated one.
///
/// The estimate is the router's own rule (four bytes to a token), so the number the window shows is
/// the number a route would use. A window is stated by `context`'s caller and defaults to zero,
/// which draws the count without a percentage rather than inventing a scale.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn paint_context(window: &AppWindow, workspace: &Arc<Mutex<Workspace>>) {
    let state = workspace.lock().expect("the workspace lock");
    let name = conversation_name(&state);
    let turns: Vec<aerie_store::context::Turn> = state
        .histories
        .get(&history_key(&state, &name))
        .map(|history| {
            history
                .iter()
                .map(|message| aerie_store::context::Turn::new(message.role, &message.content))
                .collect()
        })
        .unwrap_or_default();
    let used = aerie_store::context::tokens(&turns);
    window.set_chat_tokens(i32::try_from(used).unwrap_or(i32::MAX));
}

/// The transcript key for one bot's current conversation.
///
/// The key names the bot and the stored conversation, because one bot can hold
/// more than one. A window that keyed only by bot would draw a reply from
/// yesterday's conversation under today's.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn history_key(state: &Workspace, bot: &str) -> String {
    conversation::key(
        bot,
        state
            .current
            .get(bot)
            .map(String::as_str)
            .filter(|id| !id.is_empty()),
    )
}

/// The transcript of one bot's current conversation, when it has one.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn current_history<'a>(state: &'a Workspace, bot: &str) -> Option<&'a Vec<hub::ChatMessage>> {
    state.histories.get(&history_key(state, bot))
}

/// The conversation the window is in: the selected bot's name, or the installation's when the list
/// has not arrived yet.
///
/// It is one function because it was two, and they disagreed: a message was filed under `Aerie` by
/// the send path and looked for under the empty string by the drawing path, so a reply arrived,
/// was stored, and was never shown (§7.49.255).
///
/// The send path and the drawing path both ask this, because a key that is computed twice is a key
/// that can disagree — and it did: a message went under `Aerie` and the reply was looked for under
/// the empty string, so the answer arrived, was stored, and was never drawn.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn conversation_name(state: &Workspace) -> String {
    state
        .bots
        .get(state.selected)
        .map(|bot| bot.name.clone())
        .unwrap_or_else(|| "Aerie".to_owned())
}

/// The mailbox thread that involves `bot` in the window's current filtered view, or empty.
///
/// A turn is linked to a mailbox thread only when the thread is real and the bot is a participant;
/// no disposition or identifier is invented for a conversation with no mailbox traffic.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn mailbox_thread_for_bot(state: &Workspace, bot: &str) -> String {
    let thread = state.mailbox_thread.trim();
    if thread.is_empty() || bot.trim().is_empty() {
        return String::new();
    }
    let participates = state
        .mailbox
        .iter()
        .any(|message| message.thread_id == thread && (message.from == bot || message.to == bot));
    if participates {
        thread.to_owned()
    } else {
        String::new()
    }
}

/// The bot and mailbox thread a transcript row can open, when both are real.
///
/// The sender must be a bot the window knows and the thread must exist in the loaded mailbox with
/// that bot as a participant. An older row with empty metadata has no target and draws no action.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn open_bot_thread_target(
    sender: &str,
    thread_id: &str,
    bots: &[String],
    mailbox: &[hub::MessageInfo],
) -> Option<(String, String)> {
    let sender = sender.trim();
    let thread_id = thread_id.trim();
    if sender.is_empty() || thread_id.is_empty() {
        return None;
    }
    if !bots.iter().any(|bot| bot == sender) {
        return None;
    }
    let participates = mailbox.iter().any(|message| {
        message.thread_id == thread_id && (message.from == sender || message.to == sender)
    });
    participates.then(|| (sender.to_owned(), thread_id.to_owned()))
}

/// Draws the conversation the selected bot is having.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn paint_chat(window: &AppWindow, workspace: &Arc<Mutex<Workspace>>) {
    let mut state = workspace.lock().expect("the workspace lock");
    // The same answer the send path uses, and it has to be: a reply filed under one key and drawn
    // from another is a reply that arrives and is never shown, which is what an empty bot list did.
    let bot = conversation_name(&state);
    let key = history_key(&state, &bot);
    if state.shown != key {
        state.search_generation += 1;
        composer::switch(window, &mut state, &key);
        state.chat_filter = None;
    }
    let title = state
        .current
        .get(&bot)
        .filter(|id| !id.is_empty())
        .and_then(|id| state.titles.get(id))
        .map(|title| conversation::subject(title).to_owned())
        .filter(|title| !title.is_empty())
        .unwrap_or_else(|| {
            if state.current.get(&bot).is_some_and(|id| !id.is_empty()) {
                "Conversation".to_owned()
            } else {
                bot.clone()
            }
        });
    let bot_names: Vec<String> = state.bots.iter().map(|bot| bot.name.clone()).collect();
    let bot_roles: Vec<(String, String)> = state
        .bots
        .iter()
        .map(|bot| (bot.name.clone(), bot.role.clone()))
        .collect();
    let assistant_role = state
        .bots
        .get(state.selected)
        .map(|bot| bot.role.clone())
        .unwrap_or_default();
    let mailbox = state.mailbox.clone();
    let history = state.histories.get(&key).cloned().unwrap_or_default();
    let outline_entries = transcript::outline(&history);
    if let Some(start) = state.chat_filter
        && transcript::turn_range(&history, start).is_none()
    {
        state.chat_filter = None;
    }
    let filter = state.chat_filter;
    let filter_label = filter
        .and_then(|start| {
            outline_entries
                .iter()
                .find(|entry| entry.index == start)
                .map(|entry| entry.label.clone())
        })
        .unwrap_or_default();
    let outline_rows: Vec<ChatOutlineRow> = outline_entries
        .iter()
        .map(|entry| ChatOutlineRow {
            label: entry.label.clone().into(),
            time: entry.time.clone().into(),
            index: i32::try_from(entry.index).unwrap_or(i32::MAX),
            selected: filter == Some(entry.index),
        })
        .collect();
    let drawn = if history.is_empty() {
        Vec::new()
    } else {
        transcript::rows_identified(
            &history,
            &bot,
            &assistant_role,
            &state.open_groups,
            &state.open_steps,
        )
    };
    let drawn =
        if let Some((start, end)) = filter.and_then(|at| transcript::turn_range(&history, at)) {
            // A folded call group has no step rows to carry its own index, so include a header when any
            // call in its run lies inside the selected turn.
            let mut groups_in_turn = std::collections::BTreeSet::new();
            let mut group: i32 = -1;
            let mut at = 0;
            while at < history.len() {
                if history[at].role == transcript::CALL_ROLE {
                    group += 1;
                    let run_end = history[at..]
                        .iter()
                        .position(|message| message.role != transcript::CALL_ROLE)
                        .map_or(history.len(), |offset| at + offset);
                    if at < end && run_end > start {
                        groups_in_turn.insert(group);
                    }
                    at = run_end;
                } else {
                    at += 1;
                }
            }
            let start_i = i32::try_from(start).unwrap_or(i32::MAX);
            let end_i = i32::try_from(end).unwrap_or(i32::MAX);
            drawn
                .into_iter()
                .filter(|row| {
                    if row.header {
                        groups_in_turn.contains(&row.group)
                    } else {
                        row.index >= start_i && row.index < end_i
                    }
                })
                .collect()
        } else {
            drawn
        };
    let mut rows: Vec<ChatRow> = Vec::new();
    for row in drawn {
        let transcript::Row {
            role,
            role_detail,
            text,
            mine,
            step,
            header,
            group,
            index,
            sender,
            thread_id,
            created_at: _,
            time,
            blocks,
        } = row;
        let detail = if mine {
            String::new()
        } else {
            bot_roles
                .iter()
                .find(|(name, _)| name == &role)
                .map(|(_, role)| role.clone())
                .filter(|role| !role.is_empty())
                .unwrap_or(role_detail)
        };
        let open_thread =
            !mine && open_bot_thread_target(&sender, &thread_id, &bot_names, &mailbox).is_some();
        if step || header || blocks.is_empty() {
            rows.push(ChatRow {
                role: role.into(),
                role_detail: detail.into(),
                text: text.into(),
                mine,
                step,
                header,
                group,
                index,
                sender: sender.into(),
                thread: thread_id.into(),
                open_thread,
                time: time.into(),
                code: false,
                language: String::new().into(),
                link: false,
                link_url: String::new().into(),
                attached: false,
                block: -1,
                first: true,
                last: !(step || header),
            });
            continue;
        }
        let last = blocks.len() - 1;
        for (at, block) in blocks.iter().enumerate() {
            let (block_text, code, language, link, link_url, attached) = match block {
                transcript::Block::Code { language, code } => (
                    code.clone(),
                    true,
                    language.clone(),
                    false,
                    String::new(),
                    false,
                ),
                transcript::Block::Link { label, url } => (
                    label.clone(),
                    false,
                    String::new(),
                    true,
                    url.clone(),
                    false,
                ),
                transcript::Block::Attachments(names) => (
                    names.clone(),
                    false,
                    String::new(),
                    false,
                    String::new(),
                    true,
                ),
                other => (
                    other.rendered_text().to_owned(),
                    false,
                    String::new(),
                    false,
                    String::new(),
                    false,
                ),
            };
            rows.push(ChatRow {
                role: role.clone().into(),
                role_detail: detail.clone().into(),
                text: block_text.into(),
                mine,
                step,
                header,
                group,
                index,
                sender: sender.clone().into(),
                thread: thread_id.clone().into(),
                open_thread,
                time: time.clone().into(),
                code,
                language: language.into(),
                link,
                link_url: link_url.into(),
                attached,
                block: i32::try_from(at).unwrap_or(-1),
                first: at == 0,
                last: at == last,
            });
        }
    }
    // Retry is offered only where it is a replacement: an idle turn, no sentence in the composer's
    // message slot, and a transcript that ends on an answer to a question this window still holds.
    // A stopped turn ends on its question, and a failed one has already put it back in the box.
    let retry = !window.get_chat_busy()
        && window.get_chat_message().is_empty()
        && state.histories.get(&key).is_some_and(|history| {
            history
                .last()
                .is_some_and(|message| message.role == "assistant")
        })
        && state.last_requests.contains_key(&key);
    composer::paint(window, &state);
    drop(state);
    window.set_chat_title(title.into());
    window.set_chat_retry_available(retry);
    window.set_chat_rows(slint::ModelRc::new(slint::VecModel::from(rows)));
    window.set_chat_outline_rows(slint::ModelRc::new(slint::VecModel::from(outline_rows)));
    window.set_chat_filter_index(
        filter
            .and_then(|index| i32::try_from(index).ok())
            .unwrap_or(-1),
    );
    window.set_chat_filter_label(filter_label.into());
    // A new transcript row is a new terminal line if the map is open.
    if window.get_hub_open() {
        paint_hub(window, workspace);
    }
}

/// Draws the last run from the workspace's trace steps, or the replay cursor's slice.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn paint_trace(window: &AppWindow, workspace: &Arc<Mutex<Workspace>>) {
    let (rows, live, message, replay_available, replay_active, replay_label) = {
        let state = workspace.lock().expect("the workspace lock");
        let replay_active = state.trace_replay.is_some();
        let steps: Vec<TraceStep> = if let Some(cursor) = state.trace_replay {
            replay_steps(&state.trace_replay_events, cursor)
        } else {
            state.trace.clone()
        };
        let rows: Vec<TraceRow> = steps.iter().map(trace_row).collect();
        let replay_label = state.trace_replay.map_or_else(String::new, |cursor| {
            if state.trace_replay_events.is_empty() {
                "Replay".to_owned()
            } else {
                format!(
                    "Replay · {} of {}",
                    cursor.min(state.trace_replay_events.len() - 1) + 1,
                    state.trace_replay_events.len()
                )
            }
        });
        (
            rows,
            state.trace_running && !replay_active,
            state.trace_message.clone(),
            !state.trace_running && !state.trace_events.is_empty(),
            replay_active,
            replay_label,
        )
    };
    window.set_trace_rows(slint::ModelRc::new(slint::VecModel::from(rows)));
    window.set_trace_live(live);
    window.set_trace_message(message.into());
    window.set_trace_replay_available(replay_available);
    window.set_trace_replay_active(replay_active);
    window.set_trace_replay_label(replay_label.into());
}

#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn trace_row(step: &TraceStep) -> TraceRow {
    TraceRow {
        label: step.label.clone().into(),
        detail: step.detail.clone().into(),
        state: step.state.clone().into(),
    }
}

/// Watches the hub's run-event feed while a turn is in flight.
///
/// The feed carries `model.delta` as tokens arrive and the tool events as they happen, so a row
/// only appears after the hub emitted it. When `/window/trace` is unavailable the poller falls
/// back to the audit rows; it never invents progress.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn spawn_trace_poll(window: &AppWindow, address: String, workspace: Arc<Mutex<Workspace>>) {
    let weak = window.as_weak();
    std::thread::spawn(move || {
        while trace_running(&workspace) {
            poll_trace(&weak, &address, &workspace);
            std::thread::sleep(std::time::Duration::from_millis(400));
        }
    });
}

/// Whether the window is still drawing a running turn's trace.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn trace_running(workspace: &Arc<Mutex<Workspace>>) -> bool {
    workspace.lock().expect("the workspace lock").trace_running
}

/// One trace read, applied and painted only when it added or changed a step.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn poll_trace(weak: &slint::Weak<AppWindow>, address: &str, workspace: &Arc<Mutex<Workspace>>) {
    if !poll_trace_data(address, workspace) {
        return;
    }
    let weak = weak.clone();
    let workspace = Arc::clone(workspace);
    let _ = slint::invoke_from_event_loop(move || {
        if let Some(window) = weak.upgrade() {
            paint_trace(&window, &workspace);
        }
    });
}

/// Reads `/window/trace` (or the audit fallback) and records what arrived.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn poll_trace_data(address: &str, workspace: &Arc<Mutex<Workspace>>) -> bool {
    let (from_events, since) = {
        let state = workspace.lock().expect("the workspace lock");
        (state.trace_from_events, state.trace_since)
    };
    if from_events {
        match block_on(hub::trace(address, since)) {
            Ok(page) => return apply_live_trace_page(workspace, page),
            Err(_) => {
                workspace
                    .lock()
                    .expect("the workspace lock")
                    .trace_from_events = false;
            }
        }
    }
    let Ok(events) = block_on(hub::audit(address)) else {
        return false;
    };
    apply_trace_events(workspace, events)
}

/// Adds the typed run events after the baseline and updates the live rows.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn apply_live_trace_page(workspace: &Arc<Mutex<Workspace>>, page: hub::TracePage) -> bool {
    let mut changed = false;
    let mut state = workspace.lock().expect("the workspace lock");
    if state.trace_run.is_empty()
        && let Some(run_id) = page.run_id.as_deref().filter(|run| !run.is_empty())
    {
        state.trace_run = run_id.to_owned();
    }
    for event in page.events {
        if event.id > state.trace_since {
            state.trace_since = event.id;
        }
        if state
            .trace_events
            .iter()
            .any(|existing| existing.id == event.id)
        {
            continue;
        }
        if state.trace_run.is_empty() && !event.run_id.is_empty() {
            state.trace_run = event.run_id.clone();
        }
        if !state.trace_run.is_empty() && event.run_id != state.trace_run {
            continue;
        }
        state.trace_events.push(event.clone());
        apply_live_trace_event(&mut state, &event);
        changed = true;
    }
    changed
}

/// The longest live answer line kept for the RUN panel while tokens stream.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
const LIVE_ANSWER_CAP: usize = 4_000;

#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn cap_live_answer(text: &mut String) {
    let count = text.chars().count();
    if count <= LIVE_ANSWER_CAP {
        return;
    }
    let skip = count - LIVE_ANSWER_CAP;
    if let Some((index, _)) = text.char_indices().nth(skip) {
        text.drain(..index);
    }
}

/// Applies one typed event to the live trace rows for the RUN panel.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn apply_live_trace_event(state: &mut Workspace, event: &hub::TraceEvent) {
    let id = i64::try_from(event.id).unwrap_or(i64::MAX);
    let actor = if event.actor.is_empty() {
        "Aerie".to_owned()
    } else {
        event.actor.clone()
    };
    match event.kind.as_str() {
        "run.started" => {
            if let Some(step) = state
                .trace
                .iter_mut()
                .rev()
                .find(|step| step.state == "live")
            {
                step.label = actor;
                step.detail = "running".to_owned();
            }
        }
        "model.asked" => {
            state.trace_live_answer.clear();
            if let Some(step) = state
                .trace
                .iter_mut()
                .rev()
                .find(|step| step.state == "live")
            {
                step.label = actor;
                step.detail = "asking the model".to_owned();
                step.state = "live".to_owned();
            } else {
                state.trace.push(TraceStep {
                    id,
                    label: actor,
                    detail: "asking the model".to_owned(),
                    state: "live".to_owned(),
                });
            }
        }
        "model.delta" => {
            if event.text.is_empty() {
                return;
            }
            state.trace_live_answer.push_str(&event.text);
            cap_live_answer(&mut state.trace_live_answer);
            let detail = state.trace_live_answer.clone();
            if let Some(step) = state
                .trace
                .iter_mut()
                .rev()
                .find(|step| step.state == "live")
            {
                step.label = actor;
                step.detail = detail;
                step.state = "live".to_owned();
            } else {
                state.trace.push(TraceStep {
                    id,
                    label: actor,
                    detail,
                    state: "live".to_owned(),
                });
            }
        }
        "tool.started" => {
            let label = if event.tool.is_empty() {
                "tool".to_owned()
            } else {
                event.tool.clone()
            };
            let detail = if event.action.is_empty() {
                "running".to_owned()
            } else {
                event.action.clone()
            };
            state.trace.push(TraceStep {
                id,
                label,
                detail,
                state: "live".to_owned(),
            });
        }
        "tool.finished" => {
            let label = if event.tool.is_empty() {
                "tool".to_owned()
            } else {
                event.tool.clone()
            };
            let finished = tool_trace_step(id, &event.tool, &event.decision, &event.risk);
            if let Some(step) = state.trace.iter_mut().rev().find(|step| {
                step.state == "live"
                    && step.label == label
                    && (event.action.is_empty() || step.detail == event.action)
            }) {
                step.id = finished.id;
                step.detail = finished.detail;
                step.state = finished.state;
            } else {
                state.trace.push(finished);
            }
        }
        "run.finished" => end_live_trace_step(state, &actor, "reply received", "done"),
        "run.failed" => end_live_trace_step(state, &actor, "the reply did not arrive", "failed"),
        "run.cancelled" => end_live_trace_step(state, &actor, "stopped by you", "cancelled"),
        _ => {}
    }
}

#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn end_live_trace_step(state: &mut Workspace, actor: &str, fallback: &str, state_word: &str) {
    let detail = if state_word == "done" && !state.trace_live_answer.is_empty() {
        state.trace_live_answer.clone()
    } else {
        fallback.to_owned()
    };
    if let Some(step) = state
        .trace
        .iter_mut()
        .rev()
        .find(|step| step.state == "live")
    {
        step.label = actor.to_owned();
        step.detail = detail;
        step.state = state_word.to_owned();
    }
}

/// Adds the audit rows the transcript has not drawn yet, and says whether it added any.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn apply_trace_events(workspace: &Arc<Mutex<Workspace>>, events: Vec<hub::AuditEvent>) -> bool {
    let mut changed = false;
    let mut state = workspace.lock().expect("the workspace lock");
    let baseline = state.trace_baseline;
    let mut new: Vec<hub::AuditEvent> = events
        .into_iter()
        .filter(|event| event.id > baseline && event.action == "tool.call")
        .collect();
    new.sort_by_key(|event| event.id);
    for event in new {
        let Some(step) = trace_step(&event) else {
            continue;
        };
        if state.trace.iter().any(|existing| existing.id == step.id) {
            continue;
        }
        state.trace.push(step);
        changed = true;
    }
    changed
}

/// Renders an amount in millionths of a dollar, short enough for a picker.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn usd(micros: i64) -> String {
    let dollars = micros as f64 / 1_000_000.0;
    if dollars >= 0.01 {
        format!("${dollars:.2}")
    } else {
        format!("${dollars:.4}")
    }
}

/// Renders a price per million tokens.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn per_million(micros: i64) -> String {
    let dollars = micros as f64 / 1_000_000.0;
    if dollars >= 0.01 {
        format!("${dollars:.2}/M")
    } else {
        format!("${dollars:.4}/M")
    }
}

/// The picker's label for one model: its name and what it costs, or just the name when nobody has
/// priced it.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn model_label(name: &str, fit: Option<&hub::ModelFit>) -> String {
    let Some(model) = fit.and_then(|fit| fit.models.iter().find(|model| model.model == name))
    else {
        return name.to_owned();
    };
    if model.local || model.free {
        return format!("{name} · free");
    }
    match model.input_micros_per_million {
        Some(micros) => format!("{name} · {}", per_million(micros)),
        None => format!("{name} · unpriced"),
    }
}

/// What the router chose, or why nothing can answer.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn chosen_line(fit: &hub::ModelFit) -> String {
    match &fit.chosen {
        Some(choice) => {
            let mut line = format!(
                "Router: {}/{} · {}",
                choice.provider, choice.model, choice.reason
            );
            if let Some(estimate) = choice.estimate_micros {
                line.push_str(&format!(" · {} per call", usd(estimate)));
            }
            line
        }
        None if !fit.refused.is_empty() => {
            format!("No model can answer: {}", fit.refused.join("; "))
        }
        None => "No model can answer right now".to_owned(),
    }
}

/// What one named model costs and what it claims, so a choice is made with the facts beside it.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn model_line(fit: &hub::ModelFit, name: &str) -> String {
    let Some(model) = fit.models.iter().find(|model| model.model == name) else {
        return format!("{name} · not admitted by this installation's policy");
    };
    let mut parts = vec![format!("{}/{}", model.provider, model.model)];
    if model.local || model.free {
        parts.push("free".to_owned());
    } else {
        if let Some(input) = model.input_micros_per_million {
            parts.push(format!("{} in", per_million(input)));
        }
        if let Some(output) = model.output_micros_per_million {
            parts.push(format!("{} out", per_million(output)));
        }
    }
    if let Some(estimate) = model.estimate_micros {
        parts.push(format!("{} per call", usd(estimate)));
    }
    if model.quality > 0 {
        parts.push(format!("quality {}", model.quality));
    }
    if !model.capabilities.is_empty() {
        parts.push(model.capabilities.join(", "));
    }
    parts.push("your choice".to_owned());
    parts.join(" · ")
}

/// The sentence above the three answers, or empty when there is nothing to suggest.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn suggestion_line(suggestion: &hub::Suggestion) -> String {
    let saving = match suggestion.saving_micros {
        Some(micros) => format!("saves {} per call", usd(micros)),
        None => "costs less".to_owned(),
    };
    format!(
        "Cheaper: {}/{} {}",
        suggestion.provider, suggestion.model, saving
    )
}

/// Draws what the hub said about the picker: the labels, the reason, and a cheaper model.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn paint_fit(window: &AppWindow, workspace: &Arc<Mutex<Workspace>>) {
    let mut state = workspace.lock().expect("the workspace lock");
    let Some(fit) = state.fit.clone() else {
        window.set_chat_model_reason(slint::SharedString::default());
        window.set_chat_suggestion(slint::SharedString::default());
        return;
    };
    let selected = window
        .get_chat_model()
        .try_into()
        .ok()
        .and_then(|index: usize| state.models.get(index).cloned())
        .filter(|name| name != AUTO_LABEL);
    let reason = match &selected {
        Some(name) => model_line(&fit, name),
        None => chosen_line(&fit),
    };
    state.suggestion = fit.suggestion.clone();
    let suggestion = fit
        .suggestion
        .as_ref()
        .map_or_else(String::new, suggestion_line);
    let max_latency = fit.max_latency.clone();
    drop(state);
    window.set_chat_model_reason(reason.into());
    window.set_chat_suggestion(suggestion.into());
    paint_latency(window, max_latency.as_deref());
}

/// The picker index for a stored latency ceiling, so the composer shows what the hub stores.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn paint_latency(window: &AppWindow, max_latency: Option<&str>) {
    let index = match max_latency {
        Some("fast") => 1,
        Some("standard") => 2,
        Some("slow") => 3,
        _ => 0,
    };
    window.set_chat_latency(index);
}

/// Saves the latency ceiling picked beside the model and refreshes the router's answer.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn wire_workspace_chat_latency_chosen(
    window: &AppWindow,
    slot: &Arc<Mutex<Embedded>>,
    workspace: &Arc<Mutex<Workspace>>,
) {
    window.on_chat_latency_chosen({
        let weak = window.as_weak();
        let slot = Arc::clone(slot);
        let workspace = Arc::clone(workspace);
        move |index| {
            let address = slot.lock().expect("the address lock").address.clone();
            if address.is_empty() {
                return;
            }
            let (value, label) = match index {
                1 => ("fast", "Fast only"),
                2 => ("standard", "Fast or standard"),
                3 => ("slow", "Up to slow"),
                _ => ("", "Any speed"),
            };
            let slot = Arc::clone(&slot);
            let workspace = Arc::clone(&workspace);
            let weak = weak.clone();
            std::thread::spawn(move || {
                let outcome = block_on(hub::set_latency(&address, value));
                let _ = slint::invoke_from_event_loop(move || {
                    let Some(window) = weak.upgrade() else {
                        return;
                    };
                    match outcome {
                        Ok(()) => {
                            refresh_fit(&window, &slot, &workspace);
                            window.set_chat_message(format!("Latency limit: {label}").into());
                        }
                        Err(error) => {
                            window.set_chat_message(error.message().into());
                            refresh_fit(&window, &slot, &workspace);
                        }
                    }
                });
            });
        }
    });
}

/// Asks the hub again for the selected model's facts, after a picker change.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn refresh_fit(window: &AppWindow, slot: &Arc<Mutex<Embedded>>, workspace: &Arc<Mutex<Workspace>>) {
    let address = slot.lock().expect("the address lock").address.clone();
    if address.is_empty() {
        return;
    }
    let (model, provider) = {
        let state = workspace.lock().expect("the workspace lock");
        let model = window
            .get_chat_model()
            .try_into()
            .ok()
            .and_then(|index: usize| state.models.get(index).cloned())
            .filter(|name| name != AUTO_LABEL)
            .unwrap_or_default();
        let provider = state
            .fit
            .as_ref()
            .and_then(|fit| fit.models.iter().find(|entry| entry.model == model))
            .map_or_else(String::new, |entry| entry.provider.clone());
        (model, provider)
    };
    match block_on(hub::model_fit(&address, &model, &provider)) {
        Ok(fit) => {
            workspace.lock().expect("the workspace lock").fit = Some(fit);
            paint_fit(window, workspace);
        }
        Err(error) => window.set_chat_model_reason(error.message().into()),
    }
}

/// Answers a right-sizing suggestion without changing the model: `deny` applies this time, and
/// `deny-always` silences the task class.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn answer_suggestion(
    weak: &slint::Weak<AppWindow>,
    slot: &Arc<Mutex<Embedded>>,
    workspace: &Arc<Mutex<Workspace>>,
    decision: &str,
    message: &str,
) {
    let Some(window) = weak.upgrade() else {
        return;
    };
    let address = slot.lock().expect("the address lock").address.clone();
    let task_class = {
        let mut state = workspace.lock().expect("the workspace lock");
        state.suggestion = None;
        state
            .fit
            .as_ref()
            .map(|fit| fit.task_class.clone())
            .unwrap_or_default()
    };
    window.set_chat_suggestion(slint::SharedString::default());
    if !address.is_empty() && !task_class.is_empty() {
        let _ = block_on(hub::remember_preference(&address, &task_class, decision));
    }
    window.set_chat_message(message.into());
}

/// Connects the window's three columns: the bots, the selected bot's files and secrets, and the
/// composer's attachments and model list.
///
/// A bot is chosen rather than navigated to, so a click reloads what belongs to it and nothing else:
/// the conversation in the middle is the window's and is not thrown away by looking at another
/// persona. Files are read from this machine; the vault is a read of the hub.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn wire_workspace(
    window: &AppWindow,
    data_dir: &Path,
    slot: &Arc<Mutex<Embedded>>,
    workspace: &Arc<Mutex<Workspace>>,
    providers: &Arc<Mutex<Vec<hub::ProviderInfo>>>,
) {
    // The teams, held so a click on one does not have to ask the hub again for a list the page
    // already drew.
    let teams_cache: Arc<Mutex<Vec<hub::TeamInfo>>> = Arc::new(Mutex::new(Vec::new()));
    // The first pass, so the columns are populated before a person clicks anything.
    load_bots(window, slot, workspace);

    // The menu opens settings, which is where the provider, the installation, security, and teams
    // are. Closing it puts the conversation back; the transcript was never unmounted.
    wire_workspace_settings_toggle(window, data_dir, slot, workspace, providers, &teams_cache);
    wire_workspace_bot_chosen(window, data_dir, slot, workspace, providers, &teams_cache);
    wire_workspace_bot_icon_clicked(window, data_dir, slot, workspace, providers, &teams_cache);
    wire_workspace_customize_close(window, data_dir, slot, workspace, providers, &teams_cache);
    wire_workspace_customize_save(window, data_dir, slot, workspace, providers, &teams_cache);
    wire_workspace_customize_workspace_save(
        window,
        data_dir,
        slot,
        workspace,
        providers,
        &teams_cache,
    );
    wire_workspace_customize_network_save(
        window,
        data_dir,
        slot,
        workspace,
        providers,
        &teams_cache,
    );
    wire_workspace_customize_image_save(window, data_dir, slot, workspace, providers, &teams_cache);
    wire_workspace_grant_revoke(window, data_dir, slot, workspace, providers, &teams_cache);
    wire_workspace_bot_new(window, data_dir, slot, workspace, providers, &teams_cache);
    wire_workspace_chat_attach(window, data_dir, slot, workspace, providers, &teams_cache);
    wire_workspace_chat_attach_path(window, data_dir, slot, workspace, providers, &teams_cache);
    wire_workspace_chat_detach(window, data_dir, slot, workspace, providers, &teams_cache);
    wire_workspace_chat_model_chosen(window, data_dir, slot, workspace, providers, &teams_cache);
    wire_workspace_chat_latency_chosen(window, slot, workspace);
    wire_workspace_chat_suggestion_use(window, data_dir, slot, workspace, providers, &teams_cache);
    wire_workspace_chat_suggestion_dismiss(
        window,
        data_dir,
        slot,
        workspace,
        providers,
        &teams_cache,
    );
    wire_workspace_chat_suggestion_never(
        window,
        data_dir,
        slot,
        workspace,
        providers,
        &teams_cache,
    );
    wire_workspace_steps_toggle(window, data_dir, slot, workspace, providers, &teams_cache);
    wire_workspace_step_toggle(window, data_dir, slot, workspace, providers, &teams_cache);
    wire_workspace_computer_start(window, data_dir, slot, workspace, providers, &teams_cache);
    wire_workspace_computer_stop(window, data_dir, slot, workspace, providers, &teams_cache);
    wire_workspace_project_fit_answer(window, data_dir, slot, workspace, providers, &teams_cache);
    wire_workspace_privilege_answer(window, data_dir, slot, workspace, providers, &teams_cache);
    wire_workspace_schedule_toggle(window, data_dir, slot, workspace, providers, &teams_cache);
    wire_workspace_routine_toggle(window, data_dir, slot, workspace, providers, &teams_cache);
    wire_workspace_routine_run(window, data_dir, slot, workspace, providers, &teams_cache);
    wire_workspace_routine_add(window, data_dir, slot, workspace, providers, &teams_cache);
    wire_workspace_permissions_toggle(window, data_dir, slot, workspace, providers, &teams_cache);
    wire_workspace_network_save(window, data_dir, slot, workspace, providers, &teams_cache);
    wire_workspace_network_discover(window, data_dir, slot, workspace, providers, &teams_cache);
    wire_workspace_network_code(window, data_dir, slot, workspace, providers, &teams_cache);
    wire_workspace_team_create(window, data_dir, slot, workspace, providers, &teams_cache);
    wire_workspace_team_chosen(window, data_dir, slot, workspace, providers, &teams_cache);
    wire_workspace_team_add_member(window, data_dir, slot, workspace, providers, &teams_cache);
    wire_workspace_team_invite(window, data_dir, slot, workspace, providers, &teams_cache);
    wire_workspace_team_accept(window, data_dir, slot, workspace, providers, &teams_cache);
    wire_workspace_team_revoke(window, data_dir, slot, workspace, providers, &teams_cache);
    wire_workspace_team_remove_member(window, data_dir, slot, workspace, providers, &teams_cache);
    wire_workspace_team_set_node(window, data_dir, slot, workspace, providers, &teams_cache);
    wire_workspace_team_share(window, data_dir, slot, workspace, providers, &teams_cache);
    wire_workspace_team_grant_role(window, data_dir, slot, workspace, providers, &teams_cache);
    wire_workspace_team_revoke_role(window, data_dir, slot, workspace, providers, &teams_cache);
    wire_workspace_provider_grants(window, slot);
    wire_workspace_access_requests(window, slot);
    wire_workspace_peer_requests(window, slot);
    wire_workspace_reviews(window, slot);
    wire_workspace_memory(window, slot);
    wire_workspace_deferred(window, slot);
    wire_workspace_connectors(window, slot);
    wire_workspace_team_audit(window, slot);
}

/// Draws access requests: the ones this account answered or asked, and the ones it can answer.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn paint_access_requests(window: &AppWindow, rows: &[hub::AccessRequestInfo]) {
    let drawn: Vec<AccessRequestRow> = rows
        .iter()
        .map(|request| AccessRequestRow {
            id: request.id.clone().into(),
            who: format!("{} · {}", request.requester, request.kind).into(),
            terms: access_request_terms(request).into(),
            reason: request.reason.clone().into(),
            state: if request.state == "open" && request.expired {
                "expired".to_owned()
            } else if request.state == "open" {
                "waiting".to_owned()
            } else {
                request.state.clone()
            }
            .into(),
            answerable: request.asked_of_me && request.state == "open" && !request.expired,
        })
        .collect();
    let open: Vec<&hub::AccessRequestInfo> = rows
        .iter()
        .filter(|request| request.asked_of_me && request.state == "open" && !request.expired)
        .collect();
    let labels: Vec<slint::SharedString> = open
        .iter()
        .map(|request| {
            slint::SharedString::from(format!("{}: {}", request.requester, request.summary))
        })
        .collect();
    let ids: Vec<slint::SharedString> = open
        .iter()
        .map(|request| slint::SharedString::from(request.id.clone()))
        .collect();
    window.set_access_request_rows(slint::ModelRc::new(slint::VecModel::from(drawn)));
    window.set_access_request_options(slint::ModelRc::new(slint::VecModel::from(labels)));
    window.set_access_request_ids(slint::ModelRc::new(slint::VecModel::from(ids)));
    if window.get_access_request_index() as usize >= open.len() {
        window.set_access_request_index(0);
    }
    window.set_access_requests_message(slint::SharedString::default());
}

/// The terms under one request: the scope, the provider and models when there are any, and the
/// window it waits in.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn access_request_terms(request: &hub::AccessRequestInfo) -> String {
    let mut parts: Vec<String> = Vec::new();
    parts.push(
        match (request.scope_type.as_str(), request.scope_id.as_str()) {
            ("", "") => "no scope".to_owned(),
            (kind, "") => kind.to_owned(),
            (kind, id) => format!("{kind} {id}"),
        },
    );
    if !request.provider.is_empty() {
        parts.push(request.provider.clone());
    }
    if !request.models.is_empty() {
        parts.push(request.models.join(", "));
    }
    if !request.purposes.is_empty() {
        parts.push(request.purposes.join(", "));
    }
    if !request.task.is_empty() {
        parts.push(format!("task {}", request.task));
    }
    if request.state == "open" {
        let now = aerie_core::now_unix();
        let hours = (request.expires_at - now).max(0) / 3_600;
        parts.push(format!("waits {hours}h more"));
    } else if let Some(expires) = request.decision_expires_at {
        let days = ((expires - aerie_core::now_unix()).max(0) + 86_399) / 86_400;
        parts.push(format!("allowance {days}d left"));
    }
    parts.join(" · ")
}

#[allow(unused_variables)]
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn wire_workspace_team_audit(window: &AppWindow, slot: &Arc<Mutex<Embedded>>) {
    window.on_team_audit_export({
        let weak = window.as_weak();
        let slot = Arc::clone(slot);
        move |team, path| {
            let Some(window) = weak.upgrade() else {
                return;
            };
            let address = slot.lock().expect("the address lock").address.clone();
            if address.is_empty() {
                return;
            }
            let team = team.to_string();
            let path = path.to_string().trim().to_owned();
            if path.is_empty() {
                window.set_team_audit_message("Name a file to write the export to.".into());
                return;
            }
            window.set_team_audit_message("Exporting…".into());
            let weak = weak.clone();
            std::thread::spawn(move || {
                let outcome = block_on(hub::team_audit(&address, &team)).and_then(|value| {
                    let rows = value["rows"].as_array().map_or(0, Vec::len);
                    let bytes = serde_json::to_vec_pretty(&value).map_err(|error| {
                        aerie_core::AerieError::Storage(format!("the export: {error}"))
                    })?;
                    std::fs::write(&path, bytes).map_err(|error| {
                        aerie_core::AerieError::Invalid(format!("cannot write {path}: {error}"))
                    })?;
                    Ok::<_, aerie_core::AerieError>((rows, path.clone()))
                });
                let _ = slint::invoke_from_event_loop(move || {
                    let Some(window) = weak.upgrade() else {
                        return;
                    };
                    match outcome {
                        Ok((rows, path)) => window.set_team_audit_message(
                            format!("Exported {rows} row(s) to {path}").into(),
                        ),
                        Err(error) => window.set_team_audit_message(error.message().into()),
                    }
                });
            });
        }
    });
}

#[allow(unused_variables)]
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn wire_workspace_access_requests(window: &AppWindow, slot: &Arc<Mutex<Embedded>>) {
    window.on_access_request_answer({
        let weak = window.as_weak();
        let slot = Arc::clone(slot);
        move |id, decision, tokens_day, cost_month, days| {
            let Some(window) = weak.upgrade() else {
                return;
            };
            let address = slot.lock().expect("the address lock").address.clone();
            if address.is_empty() {
                return;
            }
            let id = id.to_string();
            window.set_access_requests_message("Answering…".into());
            let weak = weak.clone();
            std::thread::spawn(move || {
                let outcome = block_on(hub::answer_access_request(
                    &address,
                    &id,
                    decision.as_str(),
                    tokens_day.as_str(),
                    cost_month.as_str(),
                    days.as_str(),
                ));
                let _ = slint::invoke_from_event_loop(move || {
                    let Some(window) = weak.upgrade() else {
                        return;
                    };
                    match outcome {
                        Ok(rows) => {
                            paint_access_requests(&window, &rows);
                            window.set_access_requests_message(
                                "Answered. A provider allowance is a grant the router checks next."
                                    .into(),
                            );
                        }
                        Err(error) => {
                            window.set_access_requests_message(error.message().into());
                        }
                    }
                });
            });
        }
    });
}

/// Draws the connectors, the deny list, and the scopes the form offers.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn paint_connectors(window: &AppWindow, board: &hub::ConnectorBoard) {
    let rows: Vec<ConnectorRow> = board
        .connectors
        .iter()
        .map(|connector| ConnectorRow {
            name: connector.name.clone().into(),
            detail: format!(
                "{}:{} · {} {}",
                connector.host, connector.port, connector.scope_kind, connector.scope_id
            )
            .into(),
            terms: format!(
                "{} · read credential {} · write credential {} · private {} · delete {} · {} writes/{}s",
                connector.kind,
                yes_no(connector.read_credential),
                yes_no(connector.write_credential),
                yes_no(connector.allow_private),
                yes_no(connector.allow_delete),
                connector.rate_limit,
                connector.rate_window
            )
            .into(),
            enabled: connector.enabled,
        })
        .collect();
    let denies: Vec<DenyRow> = board
        .denies
        .iter()
        .map(|denied| DenyRow {
            kind: denied.kind.clone().into(),
            value: denied.value.clone().into(),
            note: denied.note.clone().into(),
        })
        .collect();
    window.set_integrations_on(board.on);
    window.set_connector_rows(slint::ModelRc::new(slint::VecModel::from(rows)));
    window.set_connector_deny_rows(slint::ModelRc::new(slint::VecModel::from(denies)));
    let mut presets = vec![slint::SharedString::from("none")];
    presets.extend(
        board
            .presets
            .iter()
            .map(|preset| slint::SharedString::from(preset.clone())),
    );
    window.set_connector_presets(slint::ModelRc::new(slint::VecModel::from(presets)));
    window.set_connector_scopes(slint::ModelRc::new(slint::VecModel::from(
        board
            .scopes
            .iter()
            .map(|scope| slint::SharedString::from(scope.clone()))
            .collect::<Vec<_>>(),
    )));
    if window.get_connector_scope_index() as usize >= board.scopes.len() {
        window.set_connector_scope_index(0);
    }
    window.set_connectors_message(if board.hidden {
        board.message.clone().into()
    } else {
        slint::SharedString::default()
    });
}

/// "yes" or "no", for a sentence about a flag.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn yes_no(value: bool) -> &'static str {
    if value { "yes" } else { "no" }
}

#[cfg(not(any(target_os = "android", target_os = "ios")))]
struct ConnectorForm {
    name: String,
    scope_kind: String,
    scope_id: String,
    host: String,
    port: String,
    path: String,
    template: String,
    preset: String,
    transport: String,
    statement: String,
    login: String,
    credential: String,
    write_credential: String,
    allow_private: bool,
    allow_delete: bool,
}

/// One connector change, owned so it can cross to a worker thread.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
enum ConnectorChange {
    Add(Box<ConnectorForm>),
    Assign {
        connector: String,
        bot: String,
        write: bool,
    },
    Deny {
        kind: String,
        value: String,
        note: String,
    },
}

/// Wires the connector card: one add, one assignment, one denial.
#[allow(unused_variables)]
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn wire_workspace_connectors(window: &AppWindow, slot: &Arc<Mutex<Embedded>>) {
    window.on_connector_add({
        let weak = window.as_weak();
        let slot = Arc::clone(slot);
        #[allow(clippy::too_many_arguments)]
        move |name,
              scope_kind,
              scope_id,
              host,
              port,
              path,
              template,
              preset,
              transport,
              statement,
              login,
              credential,
              write_credential,
              allow_private,
              allow_delete| {
            run_connector_change(
                &weak,
                &slot,
                ConnectorChange::Add(Box::new(ConnectorForm {
                    name: name.to_string(),
                    scope_kind: scope_kind.to_string(),
                    scope_id: scope_id.to_string(),
                    host: host.to_string(),
                    port: port.to_string(),
                    path: path.to_string(),
                    template: template.to_string(),
                    preset: preset.to_string(),
                    transport: transport.to_string(),
                    statement: statement.to_string(),
                    login: login.to_string(),
                    credential: credential.to_string(),
                    write_credential: write_credential.to_string(),
                    allow_private,
                    allow_delete,
                })),
            );
        }
    });
    window.on_connector_assign({
        let weak = window.as_weak();
        let slot = Arc::clone(slot);
        move |connector, bot, write| {
            run_connector_change(
                &weak,
                &slot,
                ConnectorChange::Assign {
                    connector: connector.to_string(),
                    bot: bot.to_string(),
                    write,
                },
            );
        }
    });
    window.on_connector_deny({
        let weak = window.as_weak();
        let slot = Arc::clone(slot);
        move |kind, value, note| {
            run_connector_change(
                &weak,
                &slot,
                ConnectorChange::Deny {
                    kind: kind.to_string(),
                    value: value.to_string(),
                    note: note.to_string(),
                },
            );
        }
    });
}

/// Runs one connector change on a worker thread and paints the board.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn run_connector_change(
    weak: &slint::Weak<AppWindow>,
    slot: &Arc<Mutex<Embedded>>,
    change: ConnectorChange,
) {
    let Some(window) = weak.upgrade() else {
        return;
    };
    let address = slot.lock().expect("the address lock").address.clone();
    if address.is_empty() {
        return;
    }
    window.set_connectors_message("Saving…".into());
    let weak = weak.clone();
    std::thread::spawn(move || {
        let outcome = block_on(async {
            match change {
                ConnectorChange::Add(form) => {
                    let ConnectorForm {
                        name,
                        scope_kind,
                        scope_id,
                        host,
                        port,
                        path,
                        template,
                        preset,
                        transport,
                        statement,
                        login,
                        credential,
                        write_credential,
                        allow_private,
                        allow_delete,
                    } = *form;
                    hub::add_connector(
                        &address,
                        &name,
                        &scope_kind,
                        &scope_id,
                        &host,
                        &port,
                        &path,
                        &template,
                        &preset,
                        &transport,
                        &statement,
                        &login,
                        &credential,
                        &write_credential,
                        allow_private,
                        allow_delete,
                    )
                    .await
                }
                ConnectorChange::Assign {
                    connector,
                    bot,
                    write,
                } => hub::assign_connector(&address, &connector, &bot, write).await,
                ConnectorChange::Deny { kind, value, note } => {
                    hub::deny_connector(&address, &kind, &value, &note).await
                }
            }
        });
        let _ = slint::invoke_from_event_loop(move || {
            let Some(window) = weak.upgrade() else {
                return;
            };
            match outcome {
                Ok(board) => {
                    paint_connectors(&window, &board);
                    window.set_connectors_message(
                        "Saved. A bot reaches it through its assignment.".into(),
                    );
                }
                Err(error) => window.set_connectors_message(error.message().into()),
            }
        });
    });
}

/// Draws the deferred queue.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn paint_deferred(window: &AppWindow, board: &hub::DeferredBoard) {
    let rows: Vec<DeferredRow> = board
        .tasks
        .iter()
        .map(|task| {
            let prompt: String = task.prompt.chars().take(90).collect();
            let mut terms = vec![task.state.clone()];
            if let Some(by) = task.by_time {
                terms.push(format!("due {by}"));
            }
            if task.cost_ceiling_micros > 0 {
                terms.push(format!("ceiling {} µ", task.cost_ceiling_micros));
            }
            if task.tokens > 0 {
                terms.push(format!(
                    "{} tokens · {} µ spent",
                    task.tokens, task.cost_micros
                ));
            }
            let outcome = if !task.output.trim().is_empty() {
                let answer: String = task.output.chars().take(240).collect();
                format!("“{answer}”")
            } else {
                task.error.clone()
            };
            DeferredRow {
                id: task.id.clone().into(),
                title: format!("{} · {prompt}", task.kind).into(),
                terms: terms.join(" · ").into(),
                outcome: outcome.into(),
                state: task.state.clone().into(),
                queued: task.state == "queued",
            }
        })
        .collect();
    window.set_deferred_rows(slint::ModelRc::new(slint::VecModel::from(rows)));
    if let Some(open) = &board.window {
        window.set_deferred_window(
            format!(
                "{:02}:{:02}-{:02}:{:02}",
                open.start / 60,
                open.start % 60,
                open.end / 60,
                open.end % 60
            )
            .into(),
        );
        window.set_deferred_window_timezone(open.timezone.clone().into());
    } else {
        window.set_deferred_window(slint::SharedString::default());
        window.set_deferred_window_timezone("UTC".into());
    }
    window.set_deferred_message(slint::SharedString::default());
}

/// Wires the deferred queue's actions and the paid-work window form.
#[allow(unused_variables)]
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn wire_workspace_deferred(window: &AppWindow, slot: &Arc<Mutex<Embedded>>) {
    wire_deferred_action(window, slot);
    wire_deferred_window_save(window, slot);
}

/// Wires one queue action. A promotion may call a model, so it runs off the interface thread.
#[allow(unused_variables)]
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn wire_deferred_action(window: &AppWindow, slot: &Arc<Mutex<Embedded>>) {
    window.on_deferred_act({
        let weak = window.as_weak();
        let slot = Arc::clone(slot);
        move |id, action| {
            let Some(window) = weak.upgrade() else {
                return;
            };
            let address = slot.lock().expect("the address lock").address.clone();
            if address.is_empty() {
                return;
            }
            let id = id.to_string();
            let action = action.to_string();
            window.set_deferred_message(
                if action == "promote" {
                    "Promoting and running\u{2026}"
                } else {
                    "Changing\u{2026}"
                }
                .into(),
            );
            let weak = weak.clone();
            std::thread::spawn(move || {
                let outcome = block_on(hub::deferred_action(&address, &action, &id));
                let _ = slint::invoke_from_event_loop(move || {
                    let Some(window) = weak.upgrade() else {
                        return;
                    };
                    match outcome {
                        Ok(board) => {
                            paint_deferred(&window, &board);
                            window.set_deferred_message(deferred_action_note(&action).into());
                        }
                        Err(error) => window.set_deferred_message(error.message().into()),
                    }
                });
            });
        }
    });
}

/// The note a person reads after one queue action.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn deferred_action_note(action: &str) -> &'static str {
    match action {
        "promote" => "Promoted and run. The answer is on its row.",
        "cancel" => "Cancelled. It will not run.",
        _ => "Removed from the queue.",
    }
}

/// Wires the paid-work window form.
#[allow(unused_variables)]
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn wire_deferred_window_save(window: &AppWindow, slot: &Arc<Mutex<Embedded>>) {
    window.on_deferred_window_save({
        let weak = window.as_weak();
        let slot = Arc::clone(slot);
        move |spec, timezone| {
            let Some(window) = weak.upgrade() else {
                return;
            };
            let address = slot.lock().expect("the address lock").address.clone();
            if address.is_empty() {
                return;
            }
            let spec = spec.to_string();
            let timezone = timezone.to_string();
            let cleared = spec.trim().is_empty();
            window.set_deferred_message("Saving the window\u{2026}".into());
            let weak = weak.clone();
            std::thread::spawn(move || {
                let outcome = block_on(hub::deferred_window(&address, &spec, &timezone));
                let _ = slint::invoke_from_event_loop(move || {
                    let Some(window) = weak.upgrade() else {
                        return;
                    };
                    match outcome {
                        Ok(board) => {
                            paint_deferred(&window, &board);
                            window.set_deferred_message(
                                if cleared {
                                    "Paid work window cleared."
                                } else {
                                    "Paid work window saved."
                                }
                                .into(),
                            );
                        }
                        Err(error) => window.set_deferred_message(error.message().into()),
                    }
                });
            });
        }
    });
}

/// Draws the memory entries and the choices the form offers.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn paint_memories(window: &AppWindow, board: &hub::MemoryBoard) {
    let drawn: Vec<MemoryRow> = board
        .entries
        .iter()
        .map(|entry| MemoryRow {
            id: entry.id.clone().into(),
            text: entry.text.clone().into(),
            meta: memory_terms(entry).into(),
            scope_key: entry.scope_key.clone().into(),
            pinned: entry.pinned,
            shared: entry.shared,
            imported: !entry.origin_peer.is_empty(),
        })
        .collect();
    let labels: Vec<slint::SharedString> = board
        .entries
        .iter()
        .map(|entry| {
            let text: String = entry.text.chars().take(70).collect();
            slint::SharedString::from(format!("{} · {}", entry.kind, text))
        })
        .collect();
    let ids: Vec<slint::SharedString> = board
        .entries
        .iter()
        .map(|entry| slint::SharedString::from(entry.id.clone()))
        .collect();
    let scope_keys: Vec<slint::SharedString> = board
        .entries
        .iter()
        .map(|entry| slint::SharedString::from(entry.scope_key.clone()))
        .collect();
    window.set_memory_rows(slint::ModelRc::new(slint::VecModel::from(drawn)));
    window.set_memory_options(slint::ModelRc::new(slint::VecModel::from(labels)));
    window.set_memory_ids(slint::ModelRc::new(slint::VecModel::from(ids)));
    window.set_memory_scope_keys(slint::ModelRc::new(slint::VecModel::from(scope_keys)));
    window.set_memory_kinds(slint::ModelRc::new(slint::VecModel::from(
        board
            .kinds
            .iter()
            .map(|kind| slint::SharedString::from(kind.clone()))
            .collect::<Vec<_>>(),
    )));
    window.set_memory_scopes(slint::ModelRc::new(slint::VecModel::from(
        board
            .scopes
            .iter()
            .map(|scope| slint::SharedString::from(scope.clone()))
            .collect::<Vec<_>>(),
    )));
    if window.get_memory_index() as usize >= board.entries.len() {
        window.set_memory_index(0);
    }
    window.set_memory_message(slint::SharedString::default());
}

/// One entry's kind, scope, citation, and state, in the words the card shows.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn memory_terms(entry: &hub::MemoryEntryInfo) -> String {
    let mut parts = vec![format!(
        "{} · {} {}",
        entry.kind, entry.scope, entry.scope_key
    )];
    if entry.source.trim().is_empty() {
        parts.push("no source: unverified".to_owned());
    } else {
        parts.push(format!("source: {}", entry.source));
    }
    if entry.pinned {
        parts.push("pinned".to_owned());
    }
    if entry.shared {
        parts.push("shared with peers".to_owned());
    }
    if !entry.origin_peer.is_empty() {
        parts.push(format!("from peer {}", entry.origin_peer));
    }
    if entry.expires_at.is_some() {
        parts.push("expires".to_owned());
    }
    parts.push(format!("{:.2} confidence", entry.confidence));
    parts.join(" · ")
}

/// Wires the memory card: a search, an add, and the three changes.
#[allow(unused_variables)]
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn wire_workspace_memory(window: &AppWindow, slot: &Arc<Mutex<Embedded>>) {
    window.on_memory_search_requested({
        let weak = window.as_weak();
        let slot = Arc::clone(slot);
        move |query| {
            let Some(window) = weak.upgrade() else {
                return;
            };
            let address = slot.lock().expect("the address lock").address.clone();
            if address.is_empty() {
                return;
            }
            let query = query.to_string();
            let weak = weak.clone();
            std::thread::spawn(move || {
                let outcome = block_on(hub::memories(&address, &query));
                let _ = slint::invoke_from_event_loop(move || {
                    let Some(window) = weak.upgrade() else {
                        return;
                    };
                    match outcome {
                        Ok(board) => paint_memories(&window, &board),
                        Err(error) => window.set_memory_message(error.message().into()),
                    }
                });
            });
        }
    });
    window.on_memory_add({
        let weak = window.as_weak();
        let slot = Arc::clone(slot);
        move |text, kind, scope, scope_key, source, days| {
            let Some(window) = weak.upgrade() else {
                return;
            };
            let address = slot.lock().expect("the address lock").address.clone();
            if address.is_empty() {
                return;
            }
            let text = text.to_string();
            let kind = kind.to_string();
            let scope = scope.to_string();
            let scope_key = scope_key.to_string();
            let source = source.to_string();
            let days = days.to_string();
            window.set_memory_message("Remembering…".into());
            let weak = weak.clone();
            std::thread::spawn(move || {
                let outcome = block_on(hub::add_memory(
                    &address, &text, &kind, &scope, &scope_key, &source, &days,
                ));
                let _ = slint::invoke_from_event_loop(move || {
                    let Some(window) = weak.upgrade() else {
                        return;
                    };
                    match outcome {
                        Ok(board) => {
                            paint_memories(&window, &board);
                            window.set_memory_text(slint::SharedString::default());
                            window.set_memory_message(
                                "Remembered. The next prompt in that scope carries it.".into(),
                            );
                        }
                        Err(error) => window.set_memory_message(error.message().into()),
                    }
                });
            });
        }
    });
    wire_memory_change(window, slot);
}

/// Wires the pin, forget, and edit callbacks, which all read the board back.
#[allow(unused_variables)]
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn wire_memory_change(window: &AppWindow, slot: &Arc<Mutex<Embedded>>) {
    window.on_memory_toggle_pin({
        let weak = window.as_weak();
        let slot = Arc::clone(slot);
        move |id, scope_key, pin| {
            let action = if pin { "pin" } else { "unpin" };
            run_memory_change(&weak, &slot, action, id.as_str(), scope_key.as_str(), "");
        }
    });
    window.on_memory_toggle_share({
        let weak = window.as_weak();
        let slot = Arc::clone(slot);
        move |id, scope_key, share| {
            let action = if share { "share" } else { "unshare" };
            run_memory_change(&weak, &slot, action, id.as_str(), scope_key.as_str(), "");
        }
    });
    window.on_memory_forget({
        let weak = window.as_weak();
        let slot = Arc::clone(slot);
        move |id, scope_key| {
            run_memory_change(&weak, &slot, "forget", id.as_str(), scope_key.as_str(), "");
        }
    });
    window.on_memory_edit({
        let weak = window.as_weak();
        let slot = Arc::clone(slot);
        move |id, scope_key, text| {
            run_memory_change(
                &weak,
                &slot,
                "edit",
                id.as_str(),
                scope_key.as_str(),
                text.as_str(),
            );
        }
    });
}

/// Runs one memory change on a worker thread and paints the answer.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn run_memory_change(
    weak: &slint::Weak<AppWindow>,
    slot: &Arc<Mutex<Embedded>>,
    action: &str,
    id: &str,
    scope_key: &str,
    text: &str,
) {
    let Some(window) = weak.upgrade() else {
        return;
    };
    let address = slot.lock().expect("the address lock").address.clone();
    if address.is_empty() {
        return;
    }
    let action = action.to_owned();
    let id = id.to_owned();
    let scope_key = scope_key.to_owned();
    let text = text.to_owned();
    window.set_memory_message("Changing…".into());
    let weak = weak.clone();
    std::thread::spawn(move || {
        let outcome = block_on(hub::change_memory(
            &address, &action, &id, &scope_key, &text,
        ));
        let _ = slint::invoke_from_event_loop(move || {
            let Some(window) = weak.upgrade() else {
                return;
            };
            match outcome {
                Ok(board) => {
                    paint_memories(&window, &board);
                    window.set_memory_edit_text(slint::SharedString::default());
                    window.set_memory_message(
                        match action.as_str() {
                            "forget" => {
                                "Forgotten. The row stays for the audit but no search shows it."
                            }
                            "edit" => {
                                "Corrected. The next prompt in that scope carries the new sentence."
                            }
                            _ => "Pinned. It is shown first in that scope.",
                        }
                        .into(),
                    );
                }
                Err(error) => window.set_memory_message(error.message().into()),
            }
        });
    });
}

/// Draws the reviews waiting for this account.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn paint_reviews(window: &AppWindow, rows: &[hub::ReviewAssignmentInfo]) {
    let now = aerie_core::now_unix();
    let drawn: Vec<ReviewRow> = rows
        .iter()
        .map(|review| ReviewRow {
            id: review.id.clone().into(),
            title: format!("{} · {}", review.project, review.job).into(),
            terms: format!("role {} · {}", review.role, review.state).into(),
            due: review_due(review.due_at, now, review.overdue).into(),
            overdue: review.overdue,
        })
        .collect();
    let labels: Vec<slint::SharedString> = rows
        .iter()
        .map(|review| slint::SharedString::from(format!("{} · {}", review.project, review.job)))
        .collect();
    let ids: Vec<slint::SharedString> = rows
        .iter()
        .map(|review| slint::SharedString::from(review.id.clone()))
        .collect();
    window.set_review_rows(slint::ModelRc::new(slint::VecModel::from(drawn)));
    window.set_review_options(slint::ModelRc::new(slint::VecModel::from(labels)));
    window.set_review_ids(slint::ModelRc::new(slint::VecModel::from(ids)));
    if window.get_review_index() as usize >= rows.len() {
        window.set_review_index(0);
    }
    window.set_reviews_message(slint::SharedString::default());
}

/// When one review is due, in the words a person reads: overdue, hours, days, or undated.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn review_due(due_at: Option<i64>, now: i64, overdue: bool) -> String {
    let Some(due_at) = due_at else {
        return "no deadline".to_owned();
    };
    if overdue {
        return "overdue".to_owned();
    }
    let secs = due_at.saturating_sub(now).max(0);
    if secs >= 86_400 {
        format!("due in {} days", secs / 86_400)
    } else {
        format!("due in {} hours", (secs / 3_600).max(1))
    }
}

/// Wires the review decisions: approve with an evidence hash, or ask for changes.
#[allow(unused_variables)]
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn wire_workspace_reviews(window: &AppWindow, slot: &Arc<Mutex<Embedded>>) {
    window.on_review_decide({
        let weak = window.as_weak();
        let slot = Arc::clone(slot);
        move |id, decision, evidence| {
            let Some(window) = weak.upgrade() else {
                return;
            };
            let address = slot.lock().expect("the address lock").address.clone();
            if address.is_empty() {
                return;
            }
            let id = id.to_string();
            let decision = decision.to_string();
            window.set_reviews_message("Deciding…".into());
            let weak = weak.clone();
            std::thread::spawn(move || {
                let outcome = block_on(hub::decide_review(
                    &address,
                    &id,
                    &decision,
                    evidence.as_str(),
                ));
                let _ = slint::invoke_from_event_loop(move || {
                    let Some(window) = weak.upgrade() else {
                        return;
                    };
                    match outcome {
                        Ok(rows) => {
                            paint_reviews(&window, &rows);
                            window.set_reviews_message(
                                if decision == "approve" {
                                    "Approved. The quorum is read from the assignments, so a satisfied process needs no further step."
                                } else {
                                    "Changes requested. The job's author sees it on the review's status."
                                }
                                .into(),
                            );
                        }
                        Err(error) => {
                            window.set_reviews_message(error.message().into());
                        }
                    }
                });
            });
        }
    });
}

/// Draws the provider tokens this hub holds, and the peers the ask form offers.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn paint_peer_requests(window: &AppWindow, board: &hub::PeerTokenBoard) {
    let now = aerie_core::now_unix();
    let rows: Vec<PeerTokenRow> = board
        .tokens
        .iter()
        .map(|token| PeerTokenRow {
            provider: token.provider.clone().into(),
            peer: token.peer.clone().into(),
            terms: peer_token_terms(token).into(),
            expires: peer_token_left(token.expires_at, now).into(),
        })
        .collect();
    let labels: Vec<slint::SharedString> = board
        .peers
        .iter()
        .map(|peer| slint::SharedString::from(format!("{} · {}", peer.id, peer.endpoint)))
        .collect();
    let values: Vec<slint::SharedString> = board
        .peers
        .iter()
        .map(|peer| slint::SharedString::from(peer.fingerprint.clone()))
        .collect();
    window.set_peer_token_rows(slint::ModelRc::new(slint::VecModel::from(rows)));
    window.set_ask_peer_labels(slint::ModelRc::new(slint::VecModel::from(labels)));
    window.set_ask_peer_values(slint::ModelRc::new(slint::VecModel::from(values)));
    if window.get_ask_peer_index() as usize >= board.peers.len() {
        window.set_ask_peer_index(0);
    }
    window.set_peer_requests_message(slint::SharedString::default());
}

/// How long one token has left, at the coarsest unit that says something.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn peer_token_left(expires_at: i64, now: i64) -> String {
    let secs = expires_at.saturating_sub(now).max(0);
    if secs >= 86_400 {
        format!("{} days left", secs / 86_400)
    } else if secs >= 3_600 {
        format!("{} hours left", secs / 3_600)
    } else {
        format!("{} minutes left", secs / 60)
    }
}

/// The terms under one held token: the models and purposes it opens, and the grant behind it.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn peer_token_terms(token: &hub::PeerTokenInfo) -> String {
    let models = if token.models.is_empty() {
        "no model".to_owned()
    } else {
        token.models.join(", ")
    };
    let purposes = if token.purposes.is_empty() {
        "every purpose".to_owned()
    } else {
        token.purposes.join(", ")
    };
    format!("{models} · {purposes} · grant {}", token.grant)
}

/// Wires the ask form: one signed request, then the board as it stands.
#[allow(unused_variables)]
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn wire_workspace_peer_requests(window: &AppWindow, slot: &Arc<Mutex<Embedded>>) {
    window.on_peer_ask({
        let weak = window.as_weak();
        let slot = Arc::clone(slot);
        move |peer, provider, models, purposes, summary, reason, days| {
            let Some(window) = weak.upgrade() else {
                return;
            };
            let address = slot.lock().expect("the address lock").address.clone();
            if address.is_empty() {
                return;
            }
            window.set_peer_requests_message("Asking…".into());
            let weak = weak.clone();
            std::thread::spawn(move || {
                let outcome = block_on(hub::ask_peer(
                    &address,
                    peer.as_str(),
                    provider.as_str(),
                    models.as_str(),
                    purposes.as_str(),
                    summary.as_str(),
                    reason.as_str(),
                    days.as_str(),
                ));
                let _ = slint::invoke_from_event_loop(move || {
                    let Some(window) = weak.upgrade() else {
                        return;
                    };
                    match outcome {
                        Ok(board) => {
                            paint_peer_requests(&window, &board);
                            window.set_peer_requests_message(
                                "Asked. The peer's owner answers there; the token arrives over the signed channel and appears here after the next open."
                                    .into(),
                            );
                        }
                        Err(error) => {
                            window.set_peer_requests_message(error.message().into());
                        }
                    }
                });
            });
        }
    });
}

#[allow(unused_variables)]
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn wire_workspace_provider_grants(window: &AppWindow, slot: &Arc<Mutex<Embedded>>) {
    window.on_provider_grant_create({
        let weak = window.as_weak();
        let slot = Arc::clone(slot);
        #[allow(clippy::too_many_arguments)]
        move |provider,
              kind,
              grantee,
              models,
              purposes,
              tokens_day,
              tokens_month,
              cost_month,
              days| {
            let Some(window) = weak.upgrade() else {
                return;
            };
            let address = slot.lock().expect("the address lock").address.clone();
            if address.is_empty() {
                return;
            }
            window.set_provider_grants_message("Granting…".into());
            let weak = weak.clone();
            std::thread::spawn(move || {
                let outcome = block_on(hub::create_provider_grant(
                    &address,
                    provider.as_str(),
                    kind.as_str(),
                    grantee.as_str(),
                    models.as_str(),
                    purposes.as_str(),
                    tokens_day.as_str(),
                    tokens_month.as_str(),
                    cost_month.as_str(),
                    days.as_str(),
                ));
                let _ = slint::invoke_from_event_loop(move || {
                    let Some(window) = weak.upgrade() else {
                        return;
                    };
                    match outcome {
                        Ok(board) => {
                            paint_provider_grants(&window, &board);
                            window.set_provider_grants_message(
                                "Grant saved. The router checks it before the next call.".into(),
                            );
                        }
                        Err(error) => {
                            window.set_provider_grants_message(error.message().into());
                        }
                    }
                });
            });
        }
    });
    window.on_provider_grant_revoke({
        let weak = window.as_weak();
        let slot = Arc::clone(slot);
        move |id| {
            let Some(window) = weak.upgrade() else {
                return;
            };
            let address = slot.lock().expect("the address lock").address.clone();
            if address.is_empty() {
                return;
            }
            let id = id.to_string();
            window.set_provider_grants_message("Revoking…".into());
            let weak = weak.clone();
            std::thread::spawn(move || {
                let outcome = block_on(hub::revoke_provider_grant(&address, &id));
                let _ = slint::invoke_from_event_loop(move || {
                    let Some(window) = weak.upgrade() else {
                        return;
                    };
                    match outcome {
                        Ok(board) => {
                            paint_provider_grants(&window, &board);
                            window.set_provider_grants_message(
                                "Grant revoked. New calls are refused; calls already running are not killed."
                                    .into(),
                            );
                        }
                        Err(error) => {
                            window.set_provider_grants_message(error.message().into());
                        }
                    }
                });
            });
        }
    });
}

#[allow(unused_variables)]
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn wire_workspace_settings_toggle(
    window: &AppWindow,
    data_dir: &Path,
    slot: &Arc<Mutex<Embedded>>,
    workspace: &Arc<Mutex<Workspace>>,
    providers: &Arc<Mutex<Vec<hub::ProviderInfo>>>,
    teams_cache: &Arc<Mutex<Vec<hub::TeamInfo>>>,
) {
    window.on_settings_toggle({
        let weak = window.as_weak();
        let slot = Arc::clone(slot);
        let teams_cache = Arc::clone(teams_cache);
        let providers_cache = Arc::clone(providers);
        let workspace = Arc::clone(workspace);
        move || {
            toggle_settings(
                weak.clone(),
                Arc::clone(&slot),
                Arc::clone(&providers_cache),
                Arc::clone(&teams_cache),
                Arc::clone(&workspace),
            );
        }
    });
}

/// Opens or closes Settings, refreshing its reads when it opens.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn toggle_settings(
    weak: slint::Weak<AppWindow>,
    slot: Arc<Mutex<Embedded>>,
    providers_cache: Arc<Mutex<Vec<hub::ProviderInfo>>>,
    teams_cache: Arc<Mutex<Vec<hub::TeamInfo>>>,
    workspace: Arc<Mutex<Workspace>>,
) {
    let Some(window) = weak.upgrade() else {
        return;
    };
    let open = !window.get_settings_open();
    if open {
        // Reopening Settings returns to the group the person left, including after a restart.
        let last = window.get_settings_last_section().clamp(0, 4);
        window.set_settings_section(last);
    }
    window.set_settings_open(open);
    if !open {
        // A switch changed while Settings was open is reflected as soon as the page closes, so the
        // Manage entry appears without a restart. A provider saved there also changes the model
        // picker and the empty conversation, so those are read again too.
        load_management(&window, &slot);
        refresh_selected(&window, &slot, &workspace);
        return;
    }
    window.set_manage_open(false);
    // Both are reads on the hub, and both are slow enough to be worth a thread. They are refreshed
    // on every open because a person opens settings to see the current state.
    let address = slot.lock().expect("the address lock").address.clone();
    if address.is_empty() {
        return;
    }
    let key_provider = window.get_settings_name().to_string();
    let network_slot = Arc::clone(&slot);
    std::thread::spawn(move || {
        let reads = read_settings(&address, key_provider);
        let _ = slint::invoke_from_event_loop(move || {
            let Some(window) = weak.upgrade() else {
                return;
            };
            apply_settings_reads(
                &window,
                reads,
                &providers_cache,
                &teams_cache,
                &network_slot,
            );
        });
    });
}

/// Parses a boolean flag from an environment variable or a command's output.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn parse_bool_flag(text: &str) -> Option<bool> {
    match text.trim().to_ascii_lowercase().as_str() {
        "1" | "true" | "on" | "yes" => Some(true),
        "0" | "false" | "off" | "no" => Some(false),
        _ => None,
    }
}

/// Reads one command's standard output when it exits successfully.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn command_output(program: &str, args: &[&str]) -> Option<String> {
    let output = std::process::Command::new(program)
        .args(args)
        .output()
        .ok()?;
    output
        .status
        .success()
        .then(|| String::from_utf8_lossy(&output.stdout).trim().to_owned())
}

/// Reads a GNOME/Cinnamon/MATE `enable-animations` answer: animations off means reduced motion.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn reduced_from_animations_flag(answer: &str) -> Option<bool> {
    parse_bool_flag(answer).map(|enabled| !enabled)
}

/// Reads a KDE `AnimationDurationFactor`: zero means animations are off.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn reduced_from_kde_factor(answer: &str) -> Option<bool> {
    answer
        .trim()
        .parse::<f64>()
        .ok()
        .map(|factor| factor == 0.0)
}

/// Reads the macOS `com.apple.universalaccess reduceMotion` flag.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
#[allow(dead_code)]
fn reduced_from_macos_flag(answer: &str) -> Option<bool> {
    parse_bool_flag(answer)
}

/// Reads a Windows `MinAnimate` registry answer: zero means animations are off.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
#[allow(dead_code)]
fn reduced_from_windows_minanimate(answer: &str) -> Option<bool> {
    let index = answer.to_ascii_lowercase().find("minanimate")?;
    let value = answer[index..].split_whitespace().last()?;
    parse_bool_flag(value).map(|enabled| !enabled)
}

/// The platform's own reduced-motion preference, best effort.
///
/// An explicit `AERIE_REDUCED_MOTION` value wins, which keeps a test or a walkthrough honest on a
/// headless host. Otherwise GNOME, Cinnamon, MATE, and KDE are asked on Linux, macOS answers through
/// `defaults`, and Windows reads `MinAnimate`. A host with none of these reads as motion on.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn platform_reduced_motion() -> bool {
    if let Some(value) = std::env::var("AERIE_REDUCED_MOTION")
        .ok()
        .and_then(|text| parse_bool_flag(&text))
    {
        return value;
    }
    #[cfg(target_os = "linux")]
    {
        for schema in [
            "org.gnome.desktop.interface",
            "org.cinnamon.desktop.interface",
            "org.mate.interface",
        ] {
            if let Some(answer) = command_output("gsettings", &["get", schema, "enable-animations"])
                && let Some(reduced) = reduced_from_animations_flag(&answer)
            {
                return reduced;
            }
        }
        for tool in ["kreadconfig6", "kreadconfig5"] {
            if let Some(answer) = command_output(
                tool,
                &["--group", "KDE", "--key", "AnimationDurationFactor"],
            ) && let Some(reduced) = reduced_from_kde_factor(&answer)
            {
                return reduced;
            }
        }
    }
    #[cfg(target_os = "macos")]
    {
        if let Some(answer) = command_output(
            "defaults",
            &["read", "com.apple.universalaccess", "reduceMotion"],
        ) && let Some(reduced) = reduced_from_macos_flag(&answer)
        {
            return reduced;
        }
    }
    #[cfg(target_os = "windows")]
    {
        if let Some(answer) = command_output(
            "reg",
            &[
                "query",
                "HKCU\\Control Panel\\Desktop\\WindowMetrics",
                "/v",
                "MinAnimate",
            ],
        ) && let Some(reduced) = reduced_from_windows_minanimate(&answer)
        {
            return reduced;
        }
    }
    false
}

/// Reads the stored window preferences once and applies them to the window.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn load_ui_preferences(window: &AppWindow, slot: &Arc<Mutex<Embedded>>) {
    let address = {
        let mut state = slot.lock().expect("the address lock");
        if state.preferences_loaded || state.address.is_empty() {
            return;
        }
        state.preferences_loaded = true;
        state.address.clone()
    };
    let stored = block_on(hub::ui_preferences(&address)).unwrap_or_default();
    let reduced = stored
        .reduced_motion
        .unwrap_or_else(platform_reduced_motion);
    window.set_reduced_motion(reduced);
    let section = stored.settings_section.clamp(0, 4) as i32;
    window.set_settings_last_section(section);
    window.set_settings_section(section);
}

/// Wires the two window preferences the Settings page changes.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn wire_ui_preferences(window: &AppWindow, slot: &Arc<Mutex<Embedded>>) {
    window.on_settings_section_changed({
        let weak = window.as_weak();
        let slot = Arc::clone(slot);
        move |section| {
            let Some(_window) = weak.upgrade() else {
                return;
            };
            let address = slot.lock().expect("the address lock").address.clone();
            if address.is_empty() {
                return;
            }
            let section = i64::from(section.clamp(0, 4));
            std::thread::spawn(move || {
                let _ = block_on(hub::save_ui_preferences(&address, None, Some(section)));
            });
        }
    });
    window.on_reduced_motion_changed({
        let weak = window.as_weak();
        let slot = Arc::clone(slot);
        move |on| {
            let Some(_window) = weak.upgrade() else {
                return;
            };
            let address = slot.lock().expect("the address lock").address.clone();
            if address.is_empty() {
                return;
            }
            std::thread::spawn(move || {
                let _ = block_on(hub::save_ui_preferences(&address, Some(on), None));
            });
        }
    });
}

#[cfg(not(any(target_os = "android", target_os = "ios")))]
type SettingsMetadata = (Vec<hub::ProviderPreset>, Vec<hub::RoleInfo>, Option<String>);

/// Everything Settings reads on one open.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
struct SettingsReads {
    listed: std::result::Result<Vec<hub::ProviderInfo>, aerie_core::AerieError>,
    security: std::result::Result<Vec<PanelRow>, aerie_core::AerieError>,
    checklist: std::result::Result<serde_json::Value, aerie_core::AerieError>,
    teams: std::result::Result<Vec<hub::TeamInfo>, aerie_core::AerieError>,
    provider_grants: std::result::Result<hub::ProviderGrantBoard, aerie_core::AerieError>,
    access_requests: std::result::Result<Vec<hub::AccessRequestInfo>, aerie_core::AerieError>,
    peer_tokens: std::result::Result<hub::PeerTokenBoard, aerie_core::AerieError>,
    reviews: std::result::Result<Vec<hub::ReviewAssignmentInfo>, aerie_core::AerieError>,
    memory: std::result::Result<hub::MemoryBoard, aerie_core::AerieError>,
    deferred: std::result::Result<hub::DeferredBoard, aerie_core::AerieError>,
    connectors: std::result::Result<hub::ConnectorBoard, aerie_core::AerieError>,
    grants: std::result::Result<Vec<hub::GrantInfo>, aerie_core::AerieError>,
    meta: aerie_core::Result<SettingsMetadata>,
    packs: std::result::Result<hub::Packs, aerie_core::AerieError>,
    management: std::result::Result<hub::ManagementState, aerie_core::AerieError>,
    limits: std::result::Result<hub::LimitsBoard, aerie_core::AerieError>,
    keys: std::result::Result<hub::ProviderKeys, aerie_core::AerieError>,
}

/// Reads the Settings surfaces on a worker thread.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn read_settings(address: &str, key_provider: String) -> SettingsReads {
    // The provider list is read here as well as on Reload: opening Settings is the moment a person
    // expects to see what is configured, and a list that only appeared after pressing a button said
    // "No provider yet" about a hub that had two.
    let listed = block_on(hub::providers(address));
    let security = block_on(async {
        let status = hub::window_view(address, "status").await?;
        let approvals = hub::window_view(address, "approvals").await?;
        let persist = hub::window_view(address, "persist").await?;
        Ok::<_, aerie_core::AerieError>(surfaces::security(&status, &approvals, &persist))
    });
    let teams = block_on(hub::teams(address));
    // The provider grants are their own read: the team page is where they are drawn, and one
    // failing read must not blank the members beside it.
    let provider_grants = block_on(hub::provider_grants(address));
    // The requests this account asked for or was asked: the window answers the ones made to it.
    let access_requests = block_on(hub::access_requests(address));
    // The tokens this hub holds for peers, and the peers the ask form offers.
    let peer_tokens = block_on(hub::peer_tokens(address));
    // The reviews waiting for this account: the assignments it can decide here.
    let reviews = block_on(hub::reviews(address));
    // The memory entries: the Work section lists them, and a person edits them there.
    let memory = block_on(hub::memories(address, ""));
    // The deferred queue: what light work is waiting, and what it produced.
    let deferred = block_on(hub::deferred(address));
    // The connectors and the deny list: the row a bot reaches an external system through.
    let connectors = block_on(hub::connectors(address));
    // The checklist is its own read because it names the key method and the chain, and one failing
    // check must not blank the fleet facts beside it.
    let checklist = block_on(hub::window_view(address, "checklist"));
    // The standing grants: a permission a person can take back has to be visible somewhere, and
    // Settings is where a person looks for what is in force.
    let grants = block_on(hub::grants(address));
    // The presets and the model roles come from the same provider page.
    let meta = block_on(hub::provider_meta(address));
    let packs = block_on(hub::packs(address));
    let management = block_on(hub::management(address));
    // The budgets and narrowing lists are read with the rest of Settings: a person who opens
    // the page to raise a cap expects the current spend beside the cap.
    let limits = block_on(hub::limits(address));
    // A window that has only just opened has not filled the provider form yet. Use the active
    // provider from the list this thread already read, so the pool is not asked for an empty name
    // and then left showing "no pool yet".
    let key_provider = if key_provider.is_empty() {
        listed
            .as_ref()
            .ok()
            .and_then(|list| {
                list.iter()
                    .find(|provider| provider.active)
                    .or_else(|| list.first())
            })
            .map(|provider| provider.name.clone())
            .unwrap_or_default()
    } else {
        key_provider
    };
    let keys = block_on(hub::provider_keys(address, &key_provider));
    SettingsReads {
        listed,
        security,
        checklist,
        teams,
        provider_grants,
        access_requests,
        peer_tokens,
        reviews,
        memory,
        deferred,
        connectors,
        grants,
        meta,
        packs,
        management,
        limits,
        keys,
    }
}

/// Puts the connector read on the window: the rows, or the hub's sentence.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn apply_connectors(
    window: &AppWindow,
    connectors: std::result::Result<hub::ConnectorBoard, aerie_core::AerieError>,
) {
    match connectors {
        Ok(board) => paint_connectors(window, &board),
        Err(error) => window.set_connectors_message(error.message().into()),
    }
}

/// Puts the Settings reads on the window, keeping the page usable when one read failed.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn apply_settings_reads(
    window: &AppWindow,
    reads: SettingsReads,
    providers_cache: &Arc<Mutex<Vec<hub::ProviderInfo>>>,
    teams_cache: &Arc<Mutex<Vec<hub::TeamInfo>>>,
    network_slot: &Arc<Mutex<Embedded>>,
) {
    match reads.security {
        Ok(rows) => {
            window.set_security_rows(slint::ModelRc::new(slint::VecModel::from(rows)));
            window.set_security_message(slint::SharedString::default());
        }
        Err(error) => window.set_security_message(error.message().into()),
    }
    match reads.checklist {
        Ok(answer) => {
            let rows = surfaces::checklist(&answer);
            window.set_checklist_rows(slint::ModelRc::new(slint::VecModel::from(rows)));
            window.set_checklist_message(slint::SharedString::default());
        }
        Err(error) => window.set_checklist_message(error.message().into()),
    }
    match reads.listed {
        Ok(list) => paint_providers(window, providers_cache, list),
        Err(error) => window.set_settings_message(error.message().into()),
    }
    if let Ok((presets, roles, max_latency)) = &reads.meta {
        let preset_rows = hub_preset_rows(presets);
        window.set_settings_presets(slint::ModelRc::new(slint::VecModel::from(preset_rows)));
        paint_roles(window, roles);
        paint_latency(window, max_latency.as_deref());
    }
    match reads.packs {
        Ok(packs) => {
            paint_packs(window, &packs);
            window.set_packs_message(slint::SharedString::default());
        }
        Err(error) => window.set_packs_message(error.message().into()),
    }
    paint_network(window, network_slot);
    match reads.grants {
        Ok(rows) => {
            paint_grants(window, &rows);
            window.set_grants_message(slint::SharedString::default());
        }
        Err(error) => window.set_grants_message(error.message().into()),
    }
    match reads.provider_grants {
        Ok(board) => paint_provider_grants(window, &board),
        Err(error) => window.set_provider_grants_message(error.message().into()),
    }
    match reads.access_requests {
        Ok(rows) => paint_access_requests(window, &rows),
        Err(error) => window.set_access_requests_message(error.message().into()),
    }
    match reads.peer_tokens {
        Ok(board) => paint_peer_requests(window, &board),
        Err(error) => window.set_peer_requests_message(error.message().into()),
    }
    match reads.reviews {
        Ok(rows) => paint_reviews(window, &rows),
        Err(error) => window.set_reviews_message(error.message().into()),
    }
    match reads.memory {
        Ok(board) => paint_memories(window, &board),
        Err(error) => window.set_memory_message(error.message().into()),
    }
    match reads.deferred {
        Ok(board) => paint_deferred(window, &board),
        Err(error) => window.set_deferred_message(error.message().into()),
    }
    apply_connectors(window, reads.connectors);
    match reads.teams {
        Ok(list) => {
            // The list is kept, so choosing a team is a redraw and not a second read of the same
            // rows.
            *teams_cache.lock().expect("the team cache") = list.clone();
            paint_teams(window, &list, 0);
        }
        Err(error) => window.set_teams_message(error.message().into()),
    }
    apply_settings_tail(window, reads.management, reads.limits, reads.keys);
}

/// Paints the management, limit, and key reads at the end of the settings page.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn apply_settings_tail(
    window: &AppWindow,
    management: std::result::Result<hub::ManagementState, aerie_core::AerieError>,
    limits: std::result::Result<hub::LimitsBoard, aerie_core::AerieError>,
    keys: std::result::Result<hub::ProviderKeys, aerie_core::AerieError>,
) {
    match management {
        Ok(state) => paint_management(window, &state),
        Err(error) => {
            window.set_management_available(false);
            window.set_management_message(error.message().into());
        }
    }
    match limits {
        Ok(board) => paint_limits(window, &board, None, None),
        Err(error) => {
            window.set_limits_available(false);
            window.set_limits_message(error.message().into());
        }
    }
    match keys {
        Ok(keys) => paint_keys(window, &keys),
        Err(error) => window.set_key_pool_message(error.message().into()),
    }
}

#[allow(unused_variables)]
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn wire_workspace_bot_chosen(
    window: &AppWindow,
    data_dir: &Path,
    slot: &Arc<Mutex<Embedded>>,
    workspace: &Arc<Mutex<Workspace>>,
    providers: &Arc<Mutex<Vec<hub::ProviderInfo>>>,
    teams_cache: &Arc<Mutex<Vec<hub::TeamInfo>>>,
) {
    window.on_bot_chosen({
        let weak = window.as_weak();
        let slot = Arc::clone(slot);
        let workspace = Arc::clone(workspace);
        move |index| {
            let Ok(index) = usize::try_from(index) else {
                return;
            };
            let Some(window) = weak.upgrade() else {
                return;
            };
            {
                let mut state = workspace.lock().expect("the workspace lock");
                if index >= state.bots.len() {
                    return;
                }
                state.selected = index;
            }
            window.set_bot_index(i32::try_from(index).unwrap_or(0));
            paint_bots(&window, &workspace);
            // The conversation switches with the bot, so the transcript is redrawn from the one the
            // new bot is having rather than left showing the last bot's.
            paint_chat(&window, &workspace);
            paint_context(&window, &workspace);
            refresh_selected(&window, &slot, &workspace);
        }
    });
}

#[allow(unused_variables)]
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn wire_workspace_bot_icon_clicked(
    window: &AppWindow,
    data_dir: &Path,
    slot: &Arc<Mutex<Embedded>>,
    workspace: &Arc<Mutex<Workspace>>,
    providers: &Arc<Mutex<Vec<hub::ProviderInfo>>>,
    teams_cache: &Arc<Mutex<Vec<hub::TeamInfo>>>,
) {
    window.on_bot_icon_clicked({
        let weak = window.as_weak();
        let workspace = Arc::clone(workspace);
        move |index| {
            let Ok(index) = usize::try_from(index) else {
                return;
            };
            let Some(window) = weak.upgrade() else {
                return;
            };
            {
                let mut state = workspace.lock().expect("the workspace lock");
                if index >= state.bots.len() {
                    return;
                }
                state.selected = index;
            }
            window.set_bot_index(i32::try_from(index).unwrap_or(0));
            paint_bots(&window, &workspace);
            paint_chat(&window, &workspace);
            open_customize(&window, &workspace);
        }
    });
}

#[allow(unused_variables)]
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn wire_workspace_customize_close(
    window: &AppWindow,
    data_dir: &Path,
    slot: &Arc<Mutex<Embedded>>,
    workspace: &Arc<Mutex<Workspace>>,
    providers: &Arc<Mutex<Vec<hub::ProviderInfo>>>,
    teams_cache: &Arc<Mutex<Vec<hub::TeamInfo>>>,
) {
    window.on_customize_close({
        let weak = window.as_weak();
        move || {
            if let Some(window) = weak.upgrade() {
                window.set_customize_open(false);
                window.set_customize_message("".into());
            }
        }
    });
}

#[allow(unused_variables)]
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn wire_workspace_customize_save(
    window: &AppWindow,
    data_dir: &Path,
    slot: &Arc<Mutex<Embedded>>,
    workspace: &Arc<Mutex<Workspace>>,
    providers: &Arc<Mutex<Vec<hub::ProviderInfo>>>,
    teams_cache: &Arc<Mutex<Vec<hub::TeamInfo>>>,
) {
    window.on_customize_save({
        let weak = window.as_weak();
        let slot = Arc::clone(slot);
        let workspace = Arc::clone(workspace);
        move |color| {
            let address = slot.lock().expect("the address lock").address.clone();
            if address.is_empty() {
                return;
            }
            let Some(window) = weak.upgrade() else {
                return;
            };
            let name = {
                let state = workspace.lock().expect("the workspace lock");
                state
                    .bots
                    .get(state.selected)
                    .map(|bot| bot.name.clone())
                    .unwrap_or_default()
            };
            if name.is_empty() {
                return;
            }
            match block_on(hub::set_bot_appearance(&address, &name, color.as_str())) {
                Ok(bots) => {
                    {
                        let mut state = workspace.lock().expect("the workspace lock");
                        let selected = state.selected.min(bots.len().saturating_sub(1));
                        state.bots = bots;
                        state.selected = selected;
                    }
                    paint_bots(&window, &workspace);
                    // The panel stays open on the new colour, so two chips can be compared without
                    // reopening it each time.
                    open_customize(&window, &workspace);
                }
                Err(error) => window.set_customize_message(error.message().into()),
            }
        }
    });
}

#[allow(unused_variables)]
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn wire_workspace_customize_workspace_save(
    window: &AppWindow,
    data_dir: &Path,
    slot: &Arc<Mutex<Embedded>>,
    workspace: &Arc<Mutex<Workspace>>,
    providers: &Arc<Mutex<Vec<hub::ProviderInfo>>>,
    teams_cache: &Arc<Mutex<Vec<hub::TeamInfo>>>,
) {
    window.on_customize_workspace_save({
        let weak = window.as_weak();
        let slot = Arc::clone(slot);
        let workspace = Arc::clone(workspace);
        move |chosen| {
            let address = slot.lock().expect("the address lock").address.clone();
            if address.is_empty() {
                return;
            }
            let Some(window) = weak.upgrade() else {
                return;
            };
            let name = {
                let state = workspace.lock().expect("the workspace lock");
                state
                    .bots
                    .get(state.selected)
                    .map(|bot| bot.name.clone())
                    .unwrap_or_default()
            };
            if name.is_empty() {
                return;
            }
            match block_on(hub::set_bot_workspace(&address, &name, chosen.as_str())) {
                Ok(bots) => {
                    {
                        let mut state = workspace.lock().expect("the workspace lock");
                        let selected = state.selected.min(bots.len().saturating_sub(1));
                        state.bots = bots;
                        state.selected = selected;
                    }
                    paint_bots(&window, &workspace);
                    open_customize(&window, &workspace);
                    window.set_customize_workspace_message(
                        "Saved. Its commands run in this directory and nowhere else.".into(),
                    );
                }
                Err(error) => {
                    window.set_customize_workspace_message(error.message().into());
                }
            }
        }
    });
}

#[allow(unused_variables)]
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn wire_workspace_customize_network_save(
    window: &AppWindow,
    data_dir: &Path,
    slot: &Arc<Mutex<Embedded>>,
    workspace: &Arc<Mutex<Workspace>>,
    providers: &Arc<Mutex<Vec<hub::ProviderInfo>>>,
    teams_cache: &Arc<Mutex<Vec<hub::TeamInfo>>>,
) {
    window.on_customize_network_save({
        let weak = window.as_weak();
        let slot = Arc::clone(slot);
        let workspace = Arc::clone(workspace);
        move |network, hosts| {
            let address = slot.lock().expect("the address lock").address.clone();
            if address.is_empty() {
                return;
            }
            let Some(window) = weak.upgrade() else {
                return;
            };
            let name = {
                let state = workspace.lock().expect("the workspace lock");
                state
                    .bots
                    .get(state.selected)
                    .map(|bot| bot.name.clone())
                    .unwrap_or_default()
            };
            if name.is_empty() {
                return;
            }
            match block_on(hub::set_bot_network(
                &address,
                &name,
                network.as_str(),
                hosts.as_str(),
            )) {
                Ok(bots) => {
                    {
                        let mut state = workspace.lock().expect("the workspace lock");
                        let selected = state.selected.min(bots.len().saturating_sub(1));
                        state.bots = bots;
                        state.selected = selected;
                    }
                    paint_bots(&window, &workspace);
                    open_customize(&window, &workspace);
                    window.set_customize_network_message(
                        "Saved. Its next command runs with this policy.".into(),
                    );
                }
                Err(error) => window.set_customize_network_message(error.message().into()),
            }
        }
    });
}

#[allow(unused_variables)]
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn wire_workspace_customize_image_save(
    window: &AppWindow,
    data_dir: &Path,
    slot: &Arc<Mutex<Embedded>>,
    workspace: &Arc<Mutex<Workspace>>,
    providers: &Arc<Mutex<Vec<hub::ProviderInfo>>>,
    teams_cache: &Arc<Mutex<Vec<hub::TeamInfo>>>,
) {
    window.on_customize_image_save({
        let weak = window.as_weak();
        let slot = Arc::clone(slot);
        let workspace = Arc::clone(workspace);
        move |image| {
            let address = slot.lock().expect("the address lock").address.clone();
            if address.is_empty() {
                return;
            }
            let Some(window) = weak.upgrade() else {
                return;
            };
            let name = {
                let state = workspace.lock().expect("the workspace lock");
                state
                    .bots
                    .get(state.selected)
                    .map(|bot| bot.name.clone())
                    .unwrap_or_default()
            };
            if name.is_empty() {
                return;
            }
            match block_on(hub::set_bot_image(&address, &name, image.as_str())) {
                Ok(bots) => {
                    {
                        let mut state = workspace.lock().expect("the workspace lock");
                        let selected = state.selected.min(bots.len().saturating_sub(1));
                        state.bots = bots;
                        state.selected = selected;
                    }
                    paint_bots(&window, &workspace);
                    open_customize(&window, &workspace);
                    window.set_customize_image_message(
                        "Saved. Its next command runs in this image.".into(),
                    );
                }
                Err(error) => window.set_customize_image_message(error.message().into()),
            }
        }
    });
}

#[allow(unused_variables)]
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn wire_workspace_grant_revoke(
    window: &AppWindow,
    data_dir: &Path,
    slot: &Arc<Mutex<Embedded>>,
    workspace: &Arc<Mutex<Workspace>>,
    providers: &Arc<Mutex<Vec<hub::ProviderInfo>>>,
    teams_cache: &Arc<Mutex<Vec<hub::TeamInfo>>>,
) {
    window.on_grant_revoke({
        let weak = window.as_weak();
        let slot = Arc::clone(slot);
        move |id| {
            let address = slot.lock().expect("the address lock").address.clone();
            if address.is_empty() {
                return;
            }
            let Some(window) = weak.upgrade() else {
                return;
            };
            match block_on(hub::revoke_grant(&address, id.as_str())) {
                Ok(rows) => {
                    paint_grants(&window, &rows);
                    window.set_grants_message("Revoked. It will be asked again.".into());
                }
                Err(error) => window.set_grants_message(error.message().into()),
            }
        }
    });
}

#[allow(unused_variables)]
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn wire_workspace_bot_new(
    window: &AppWindow,
    data_dir: &Path,
    slot: &Arc<Mutex<Embedded>>,
    workspace: &Arc<Mutex<Workspace>>,
    providers: &Arc<Mutex<Vec<hub::ProviderInfo>>>,
    teams_cache: &Arc<Mutex<Vec<hub::TeamInfo>>>,
) {
    window.on_bot_new({
        let weak = window.as_weak();
        let slot = Arc::clone(slot);
        let workspace = Arc::clone(workspace);
        move |name| {
            let address = slot.lock().expect("the address lock").address.clone();
            if address.is_empty() {
                return;
            }
            let weak = weak.clone();
            let workspace = Arc::clone(&workspace);
            let slot = Arc::clone(&slot);
            std::thread::spawn(move || {
                let outcome = block_on(hub::save_bot(&address, name.as_str(), "", "", true, ""));
                let _ = slint::invoke_from_event_loop(move || {
                    let Some(window) = weak.upgrade() else {
                        return;
                    };
                    match outcome {
                        Ok(bots) => {
                            // The new bot becomes the selected one: a person who typed a name meant
                            // to talk to it.
                            let selected = bots
                                .iter()
                                .position(|bot| bot.name == name.as_str())
                                .unwrap_or(0);
                            {
                                let mut state = workspace.lock().expect("the workspace lock");
                                state.bots = bots;
                                state.selected = selected;
                            }
                            paint_bots(&window, &workspace);
                            refresh_selected(&window, &slot, &workspace);
                        }
                        Err(error) => window.set_chat_message(error.message().into()),
                    }
                });
            });
        }
    });
}

#[allow(unused_variables)]
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn wire_workspace_chat_attach(
    window: &AppWindow,
    data_dir: &Path,
    slot: &Arc<Mutex<Embedded>>,
    workspace: &Arc<Mutex<Workspace>>,
    providers: &Arc<Mutex<Vec<hub::ProviderInfo>>>,
    teams_cache: &Arc<Mutex<Vec<hub::TeamInfo>>>,
) {
    window.on_paste_image({
        let weak = window.as_weak();
        let ws = workspace.clone();
        move || {
            let Some(w) = weak.upgrade() else { return };
            let revision = composer::ticket(&ws);
            let weak = weak.clone();
            let ws = ws.clone();
            w.set_chat_file_message("Reading the clipboard image…".into());
            std::thread::spawn(move || {
                let result = attach::clipboard_image();
                let _=slint::invoke_from_event_loop(move || {
                    let Some(w) = weak.upgrade() else { return };
                    let mut s = ws.lock().expect("workspace");
                    if s.composer.revision != revision { return; }
                    if s.files.len() >= attach::MAX_ATTACHMENTS || s.files.iter().any(|f|f.png.is_some()) {
                        w.set_chat_file_message("Remove an attachment first. One image per message.".into());
                        return;
                    }
                    match result {
                        Ok(file) => {
                            s.files.push(file);
                            render_files(&w, &s);
                            w.set_preview_index(i32::try_from(s.files.len() - 1).unwrap_or_default());
                            w.set_chat_file_message("Image ready. Select a vision model. Image turns use plain chat without tools.".into());
                        }
                        Err(e) => w.set_chat_file_message(e.message().into()),
                    }
                });
            });
        }
    });
    window.on_chat_attach({
        let weak = window.as_weak();
        let workspace = Arc::clone(workspace);
        move || {
            let weak = weak.clone();
            let workspace = Arc::clone(&workspace);
            let ticket = composer::ticket(&workspace);
            std::thread::spawn(move || {
                let picked = attach::pick_files().unwrap_or(None);
                let Some(paths) = picked else {
                    return;
                };
                let _ = slint::invoke_from_event_loop(move || {
                    let Some(window) = weak.upgrade() else {
                        return;
                    };
                    if composer::ticket(&workspace) == ticket {
                        add_files(&window, &workspace, &paths);
                    } else {
                        window.set_chat_file_message(
                            "Conversation changed. Select the files again.".into(),
                        );
                    }
                });
            });
        }
    });
}

#[allow(unused_variables)]
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn wire_workspace_chat_attach_path(
    window: &AppWindow,
    data_dir: &Path,
    slot: &Arc<Mutex<Embedded>>,
    workspace: &Arc<Mutex<Workspace>>,
    providers: &Arc<Mutex<Vec<hub::ProviderInfo>>>,
    teams_cache: &Arc<Mutex<Vec<hub::TeamInfo>>>,
) {
    window.on_chat_attach_path({
        let weak = window.as_weak();
        let workspace = Arc::clone(workspace);
        move |path| {
            let Some(window) = weak.upgrade() else {
                return;
            };
            let path = path.to_string();
            if path.trim().is_empty() {
                return;
            }
            add_files(&window, &workspace, &[std::path::PathBuf::from(path)]);
        }
    });
}

#[allow(unused_variables)]
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn wire_workspace_chat_detach(
    window: &AppWindow,
    data_dir: &Path,
    slot: &Arc<Mutex<Embedded>>,
    workspace: &Arc<Mutex<Workspace>>,
    providers: &Arc<Mutex<Vec<hub::ProviderInfo>>>,
    teams_cache: &Arc<Mutex<Vec<hub::TeamInfo>>>,
) {
    window.on_chat_detach({
        let weak = window.as_weak();
        let workspace = Arc::clone(workspace);
        move |index| {
            let Some(window) = weak.upgrade() else {
                return;
            };
            let Ok(index) = usize::try_from(index) else {
                return;
            };
            {
                let mut state = workspace.lock().expect("the workspace lock");
                if index < state.files.len() {
                    state.files.remove(index);
                }
            }
            paint_files(&window, &workspace);
        }
    });
}

#[allow(unused_variables)]
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn wire_workspace_chat_model_chosen(
    window: &AppWindow,
    data_dir: &Path,
    slot: &Arc<Mutex<Embedded>>,
    workspace: &Arc<Mutex<Workspace>>,
    providers: &Arc<Mutex<Vec<hub::ProviderInfo>>>,
    teams_cache: &Arc<Mutex<Vec<hub::TeamInfo>>>,
) {
    window.on_chat_model_chosen({
        let weak = window.as_weak();
        let slot = Arc::clone(slot);
        let workspace = Arc::clone(workspace);
        move |_| {
            let Some(window) = weak.upgrade() else {
                return;
            };
            {
                let mut state = workspace.lock().expect("workspace");
                state.composer.model_override = usize::try_from(window.get_chat_model())
                    .ok()
                    .and_then(|i| state.models.get(i).cloned());
            }
            refresh_fit(&window, &slot, &workspace);
        }
    });
}

#[allow(unused_variables)]
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn wire_workspace_chat_suggestion_use(
    window: &AppWindow,
    data_dir: &Path,
    slot: &Arc<Mutex<Embedded>>,
    workspace: &Arc<Mutex<Workspace>>,
    providers: &Arc<Mutex<Vec<hub::ProviderInfo>>>,
    teams_cache: &Arc<Mutex<Vec<hub::TeamInfo>>>,
) {
    window.on_chat_suggestion_use({
        let weak = window.as_weak();
        let slot = Arc::clone(slot);
        let workspace = Arc::clone(workspace);
        move || {
            let Some(window) = weak.upgrade() else {
                return;
            };
            let address = slot.lock().expect("the address lock").address.clone();
            if address.is_empty() {
                return;
            }
            let (suggestion, task_class, index) = {
                let state = workspace.lock().expect("the workspace lock");
                let suggestion = state.suggestion.clone();
                let task_class = state
                    .fit
                    .as_ref()
                    .map(|fit| fit.task_class.clone())
                    .unwrap_or_default();
                let index = suggestion
                    .as_ref()
                    .and_then(|suggestion| {
                        state
                            .models
                            .iter()
                            .position(|model| model == &suggestion.model)
                    })
                    .and_then(|index| i32::try_from(index).ok());
                (suggestion, task_class, index)
            };
            let Some(suggestion) = suggestion else {
                return;
            };
            if let Some(index) = index {
                window.set_chat_model(index);
            }
            if !task_class.is_empty() {
                let _ = block_on(hub::remember_preference(&address, &task_class, "allow"));
            }
            refresh_fit(&window, &slot, &workspace);
            window.set_chat_message(
                format!("right-sized to {} for this conversation", suggestion.model).into(),
            );
        }
    });
}

#[allow(unused_variables)]
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn wire_workspace_chat_suggestion_dismiss(
    window: &AppWindow,
    data_dir: &Path,
    slot: &Arc<Mutex<Embedded>>,
    workspace: &Arc<Mutex<Workspace>>,
    providers: &Arc<Mutex<Vec<hub::ProviderInfo>>>,
    teams_cache: &Arc<Mutex<Vec<hub::TeamInfo>>>,
) {
    window.on_chat_suggestion_dismiss({
        let weak = window.as_weak();
        let slot = Arc::clone(slot);
        let workspace = Arc::clone(workspace);
        move || answer_suggestion(&weak, &slot, &workspace, "deny", "kept the current model")
    });
}

#[allow(unused_variables)]
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn wire_workspace_chat_suggestion_never(
    window: &AppWindow,
    data_dir: &Path,
    slot: &Arc<Mutex<Embedded>>,
    workspace: &Arc<Mutex<Workspace>>,
    providers: &Arc<Mutex<Vec<hub::ProviderInfo>>>,
    teams_cache: &Arc<Mutex<Vec<hub::TeamInfo>>>,
) {
    window.on_chat_suggestion_never({
        let weak = window.as_weak();
        let slot = Arc::clone(slot);
        let workspace = Arc::clone(workspace);
        move || {
            answer_suggestion(
                &weak,
                &slot,
                &workspace,
                "deny-always",
                "no more suggestions for this kind of work",
            );
        }
    });
}

#[allow(unused_variables)]
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn wire_workspace_steps_toggle(
    window: &AppWindow,
    data_dir: &Path,
    slot: &Arc<Mutex<Embedded>>,
    workspace: &Arc<Mutex<Workspace>>,
    providers: &Arc<Mutex<Vec<hub::ProviderInfo>>>,
    teams_cache: &Arc<Mutex<Vec<hub::TeamInfo>>>,
) {
    window.on_steps_toggle({
        let weak = window.as_weak();
        let workspace = Arc::clone(workspace);
        move |group| {
            let Ok(group) = usize::try_from(group) else {
                return;
            };
            let Some(window) = weak.upgrade() else {
                return;
            };
            {
                let mut state = workspace.lock().expect("the workspace lock");
                if !state.open_groups.remove(&group) {
                    state.open_groups.insert(group);
                }
            }
            paint_chat(&window, &workspace);
        }
    });
}

#[allow(unused_variables)]
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn wire_workspace_step_toggle(
    window: &AppWindow,
    data_dir: &Path,
    slot: &Arc<Mutex<Embedded>>,
    workspace: &Arc<Mutex<Workspace>>,
    providers: &Arc<Mutex<Vec<hub::ProviderInfo>>>,
    teams_cache: &Arc<Mutex<Vec<hub::TeamInfo>>>,
) {
    window.on_step_toggle({
        let weak = window.as_weak();
        let workspace = Arc::clone(workspace);
        move |index| {
            let Ok(index) = usize::try_from(index) else {
                return;
            };
            let Some(window) = weak.upgrade() else {
                return;
            };
            {
                let mut state = workspace.lock().expect("the workspace lock");
                if !state.open_steps.remove(&index) {
                    state.open_steps.insert(index);
                }
            }
            paint_chat(&window, &workspace);
        }
    });
}

#[allow(unused_variables)]
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn wire_workspace_computer_start(
    window: &AppWindow,
    data_dir: &Path,
    slot: &Arc<Mutex<Embedded>>,
    workspace: &Arc<Mutex<Workspace>>,
    providers: &Arc<Mutex<Vec<hub::ProviderInfo>>>,
    teams_cache: &Arc<Mutex<Vec<hub::TeamInfo>>>,
) {
    window.on_computer_start({
        let weak = window.as_weak();
        let slot = Arc::clone(slot);
        let workspace = Arc::clone(workspace);
        move || {
            let address = slot.lock().expect("the address lock").address.clone();
            if address.is_empty() {
                return;
            }
            let Some(window) = weak.upgrade() else {
                return;
            };
            let name = {
                let state = workspace.lock().expect("the workspace lock");
                state
                    .bots
                    .get(state.selected)
                    .map(|bot| bot.name.clone())
                    .unwrap_or_default()
            };
            if name.is_empty() {
                return;
            }
            window.set_computer_starting(true);
            window.set_computer_message("Starting the bot's computer…".into());
            match block_on(hub::computer(&address, &name, "start")) {
                // The list is the state: reading it back is what draws the answer, rather than a
                // prediction of what the hub recorded.
                Ok(info) => {
                    load_bots(&window, &slot, &workspace);
                    // A machine that refused left the row `stopped`; the panel says so in the
                    // machine's words rather than showing a computer that silently did not wake.
                    if !info.message.is_empty() {
                        window.set_computer_message(info.message.into());
                    }
                }
                Err(error) => {
                    window.set_computer_starting(false);
                    window.set_computer_message(error.message().into());
                }
            }
        }
    });
}

#[allow(unused_variables)]
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn wire_workspace_computer_stop(
    window: &AppWindow,
    data_dir: &Path,
    slot: &Arc<Mutex<Embedded>>,
    workspace: &Arc<Mutex<Workspace>>,
    providers: &Arc<Mutex<Vec<hub::ProviderInfo>>>,
    teams_cache: &Arc<Mutex<Vec<hub::TeamInfo>>>,
) {
    window.on_computer_stop({
        let weak = window.as_weak();
        let slot = Arc::clone(slot);
        let workspace = Arc::clone(workspace);
        move || {
            let address = slot.lock().expect("the address lock").address.clone();
            if address.is_empty() {
                return;
            }
            let Some(window) = weak.upgrade() else {
                return;
            };
            let name = {
                let state = workspace.lock().expect("the workspace lock");
                state
                    .bots
                    .get(state.selected)
                    .map(|bot| bot.name.clone())
                    .unwrap_or_default()
            };
            if name.is_empty() {
                return;
            }
            window.set_computer_starting(true);
            match block_on(hub::computer(&address, &name, "stop")) {
                Ok(info) => {
                    load_bots(&window, &slot, &workspace);
                    if !info.message.is_empty() {
                        window.set_computer_message(info.message.into());
                    }
                }
                Err(error) => {
                    window.set_computer_starting(false);
                    window.set_computer_message(error.message().into());
                }
            }
        }
    });
}

#[allow(unused_variables)]
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn wire_workspace_project_fit_answer(
    window: &AppWindow,
    data_dir: &Path,
    slot: &Arc<Mutex<Embedded>>,
    workspace: &Arc<Mutex<Workspace>>,
    providers: &Arc<Mutex<Vec<hub::ProviderInfo>>>,
    teams_cache: &Arc<Mutex<Vec<hub::TeamInfo>>>,
) {
    window.on_project_fit_answer({
        let weak = window.as_weak();
        let slot = Arc::clone(slot);
        move |id, action, project| {
            let address = slot.lock().expect("the address lock").address.clone();
            if address.is_empty() {
                return;
            }
            let Some(window) = weak.upgrade() else {
                return;
            };
            match block_on(hub::answer_project_fit(
                &address,
                id.as_str(),
                action.as_str(),
                project.as_str(),
            )) {
                Ok(()) => {
                    load_project_fit(&window, &address);
                    window.set_project_fit_message(
                        match action.as_str() {
                            "continue" => "Continued once.",
                            "allow" => "Allowed for this project from now on.",
                            "switch" => "Switched; the request continues in the other project.",
                            "deny" => "Denied for this project.",
                            _ => "Cancelled.",
                        }
                        .into(),
                    );
                }
                Err(error) => window.set_project_fit_message(error.message().into()),
            }
        }
    });
}

#[allow(unused_variables)]
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn wire_workspace_privilege_answer(
    window: &AppWindow,
    data_dir: &Path,
    slot: &Arc<Mutex<Embedded>>,
    workspace: &Arc<Mutex<Workspace>>,
    providers: &Arc<Mutex<Vec<hub::ProviderInfo>>>,
    teams_cache: &Arc<Mutex<Vec<hub::TeamInfo>>>,
) {
    window.on_privilege_answer({
        let weak = window.as_weak();
        let slot = Arc::clone(slot);
        let workspace = Arc::clone(workspace);
        move |id, answer| {
            let address = slot.lock().expect("the address lock").address.clone();
            if address.is_empty() {
                return;
            }
            let Some(window) = weak.upgrade() else {
                return;
            };
            match block_on(hub::decide_privilege(
                &address,
                id.as_str(),
                answer.as_str(),
            )) {
                Ok(rows) => {
                    paint_privileges(&window, &rows, &workspace);
                    window.set_privilege_message(
                        match answer.as_str() {
                            "allow-once" => "Allowed, once.",
                            "allow-session" => "Allowed until this hub stops.",
                            "allow-always" => "Allowed from now on. It can be revoked in Settings.",
                            _ => "Refused. The assistant was told so in one sentence.",
                        }
                        .into(),
                    );
                }
                Err(error) => window.set_privilege_message(error.message().into()),
            }
        }
    });
}

#[allow(unused_variables)]
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn wire_workspace_schedule_toggle(
    window: &AppWindow,
    data_dir: &Path,
    slot: &Arc<Mutex<Embedded>>,
    workspace: &Arc<Mutex<Workspace>>,
    providers: &Arc<Mutex<Vec<hub::ProviderInfo>>>,
    teams_cache: &Arc<Mutex<Vec<hub::TeamInfo>>>,
) {
    window.on_schedule_toggle({
        let weak = window.as_weak();
        let slot = Arc::clone(slot);
        let workspace = Arc::clone(workspace);
        move |name, active| {
            let address = slot.lock().expect("the address lock").address.clone();
            if address.is_empty() {
                return;
            }
            let Some(window) = weak.upgrade() else {
                return;
            };
            match block_on(hub::set_schedule_state(&address, name.as_str(), !active)) {
                Ok(list) => {
                    let selected = {
                        let state = workspace.lock().expect("the workspace lock");
                        state
                            .bots
                            .get(state.selected)
                            .map(|bot| bot.name.clone())
                            .unwrap_or_default()
                    };
                    paint_schedules(&window, &list, &selected);
                    window.set_schedules_message(
                        if active {
                            "Paused. It will not fire until it is switched on again."
                        } else {
                            "On. It fires at its next time."
                        }
                        .into(),
                    );
                }
                Err(error) => window.set_schedules_message(error.message().into()),
            }
        }
    });
}

#[allow(unused_variables)]
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn wire_workspace_routine_toggle(
    window: &AppWindow,
    data_dir: &Path,
    slot: &Arc<Mutex<Embedded>>,
    workspace: &Arc<Mutex<Workspace>>,
    providers: &Arc<Mutex<Vec<hub::ProviderInfo>>>,
    teams_cache: &Arc<Mutex<Vec<hub::TeamInfo>>>,
) {
    window.on_routine_toggle({
        let weak = window.as_weak();
        let slot = Arc::clone(slot);
        let workspace = Arc::clone(workspace);
        move |name, active| {
            let address = slot.lock().expect("the address lock").address.clone();
            if address.is_empty() {
                return;
            }
            let Some(window) = weak.upgrade() else {
                return;
            };
            let action = if active { "pause" } else { "resume" };
            match block_on(hub::routine_action(&address, name.as_str(), action)) {
                Ok((rows, message)) => {
                    paint_routines(&window, &rows, &message, &workspace);
                    window.set_routines_message(
                        if active {
                            "Paused. It will not fire until it is switched on again."
                        } else {
                            "On. It fires at its next time."
                        }
                        .into(),
                    );
                }
                Err(error) => window.set_routines_message(error.message().into()),
            }
        }
    });
}

#[allow(unused_variables)]
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn wire_workspace_routine_run(
    window: &AppWindow,
    data_dir: &Path,
    slot: &Arc<Mutex<Embedded>>,
    workspace: &Arc<Mutex<Workspace>>,
    providers: &Arc<Mutex<Vec<hub::ProviderInfo>>>,
    teams_cache: &Arc<Mutex<Vec<hub::TeamInfo>>>,
) {
    window.on_routine_run({
        let weak = window.as_weak();
        let slot = Arc::clone(slot);
        let workspace = Arc::clone(workspace);
        move |name| {
            let address = slot.lock().expect("the address lock").address.clone();
            if address.is_empty() {
                return;
            }
            let Some(window) = weak.upgrade() else {
                return;
            };
            match block_on(hub::routine_action(&address, name.as_str(), "run-now")) {
                Ok((rows, message)) => {
                    paint_routines(&window, &rows, &message, &workspace);
                    window.set_routines_message("Due at the next scheduler tick.".into());
                }
                Err(error) => window.set_routines_message(error.message().into()),
            }
        }
    });
}

#[allow(unused_variables)]
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn wire_workspace_routine_add(
    window: &AppWindow,
    data_dir: &Path,
    slot: &Arc<Mutex<Embedded>>,
    workspace: &Arc<Mutex<Workspace>>,
    providers: &Arc<Mutex<Vec<hub::ProviderInfo>>>,
    teams_cache: &Arc<Mutex<Vec<hub::TeamInfo>>>,
) {
    window.set_schedule_zone(iana_time_zone::get_timezone().unwrap_or_default().into());
    window.on_routine_add({
        let weak = window.as_weak();
        let slot = Arc::clone(slot);
        let workspace = Arc::clone(workspace);
        move |name,
              bot,
              prompt,
              scope,
              write_scope,
              every,
              cron,
              timezone,
              budget,
              reasoning_effort,
              deliver,
              catch_up| {
            let address = slot.lock().expect("the address lock").address.clone();
            if address.is_empty() {
                return;
            }
            let Some(window) = weak.upgrade() else {
                return;
            };
            match block_on(hub::add_routine(
                &address,
                &hub::NewRoutineForm {
                    name: name.as_str(),
                    bot: bot.as_str(),
                    prompt: prompt.as_str(),
                    scope: scope.as_str(),
                    write_scope: write_scope.as_str(),
                    every_minutes: every.as_str(),
                    cron: cron.as_str(),
                    timezone: timezone.as_str(),
                    budget_dollars: budget.as_str(),
                    reasoning_effort: reasoning_effort.as_str(),
                    deliver: deliver.as_str(),
                    catch_up,
                },
            )) {
                Ok((rows, message)) => {
                    paint_routines(&window, &rows, &message, &workspace);
                    window.set_routine_name(slint::SharedString::default());
                    window.set_routine_prompt(slint::SharedString::default());
                    window.set_routines_message(
                        if write_scope.trim().is_empty() {
                            "Added. It runs read-only, and the switch pauses it."
                        } else {
                            "Added with its declared write. A write still goes through the gate; the switch pauses it."
                        }
                        .into(),
                    );
                }
                Err(error) => window.set_routines_message(error.message().into()),
            }
        }
    });

    window.on_routine_edit({
        let weak = window.as_weak();
        let workspace = Arc::clone(workspace);
        move |name| {
            let Some(window) = weak.upgrade() else {
                return;
            };
            let found = {
                let state = workspace.lock().expect("the workspace lock");
                state
                    .routines
                    .iter()
                    .find(|routine| routine.name == name.as_str())
                    .cloned()
            };
            let Some(routine) = found else {
                window.set_routines_message(
                    "That routine is no longer listed; reload the panel.".into(),
                );
                return;
            };
            window.set_routine_editing(routine.name.clone().into());
            window.set_routine_name(routine.name.clone().into());
            window.set_routine_bot(routine.bot.clone().into());
            window.set_routine_prompt(routine.prompt.clone().into());
            window.set_routine_scope(routine.scope.clone().into());
            window.set_routine_write_scope(routine.write_scope.clone().into());
            if routine.spec_kind == "cron" {
                window.set_routine_every(slint::SharedString::default());
                window.set_routine_cron(routine.cron.clone().into());
                window.set_routine_timezone(routine.timezone.clone().into());
            } else {
                let minutes = (routine.interval_secs / 60).max(1);
                window.set_routine_every(minutes.to_string().into());
                window.set_routine_cron(slint::SharedString::default());
                window.set_routine_timezone(slint::SharedString::default());
            }
            window.set_routine_budget(dollars_from_micros(routine.budget_micros).into());
            window.set_routine_reasoning_effort(routine.reasoning_effort.clone().into());
            window.set_routine_deliver(routine.deliver.clone().into());
            window.set_routine_catch_up(routine.missed_run == "catch_up");
            window.set_routines_message(format!("Editing {}.", routine.name).into());
        }
    });

    window.on_routine_update({
        let weak = window.as_weak();
        let slot = Arc::clone(slot);
        let workspace = Arc::clone(workspace);
        move |name,
              bot,
              prompt,
              scope,
              write_scope,
              every,
              cron,
              timezone,
              budget,
              reasoning_effort,
              deliver,
              catch_up| {
            let address = slot.lock().expect("the address lock").address.clone();
            if address.is_empty() {
                return;
            }
            let Some(window) = weak.upgrade() else {
                return;
            };
            match block_on(hub::edit_routine(
                &address,
                name.as_str(),
                &hub::NewRoutineForm {
                    name: name.as_str(),
                    bot: bot.as_str(),
                    prompt: prompt.as_str(),
                    scope: scope.as_str(),
                    write_scope: write_scope.as_str(),
                    every_minutes: every.as_str(),
                    cron: cron.as_str(),
                    timezone: timezone.as_str(),
                    budget_dollars: budget.as_str(),
                    reasoning_effort: reasoning_effort.as_str(),
                    deliver: deliver.as_str(),
                    catch_up,
                },
            )) {
                Ok((rows, message)) => {
                    paint_routines(&window, &rows, &message, &workspace);
                    window.set_routine_editing(slint::SharedString::default());
                    window.set_routine_name(slint::SharedString::default());
                    window.set_routine_prompt(slint::SharedString::default());
                    window.set_routine_every(slint::SharedString::default());
                    window.set_routine_cron(slint::SharedString::default());
                    window.set_routine_timezone(slint::SharedString::default());
                    window.set_routine_budget(slint::SharedString::default());
                    window
                        .set_routines_message("Updated. The fields and timing are stored.".into());
                }
                Err(error) => window.set_routines_message(error.message().into()),
            }
        }
    });

    window.on_routine_cancel({
        let weak = window.as_weak();
        move || {
            let Some(window) = weak.upgrade() else {
                return;
            };
            window.set_routine_editing(slint::SharedString::default());
            window.set_routine_name(slint::SharedString::default());
            window.set_routine_prompt(slint::SharedString::default());
            window.set_routine_scope(slint::SharedString::default());
            window.set_routine_write_scope(slint::SharedString::default());
            window.set_routine_every(slint::SharedString::default());
            window.set_routine_cron(slint::SharedString::default());
            window.set_routine_timezone(slint::SharedString::default());
            window.set_routine_budget(slint::SharedString::default());
            window.set_routine_reasoning_effort(slint::SharedString::default());
            window.set_routine_deliver(slint::SharedString::default());
            window.set_routine_catch_up(false);
            window.set_routines_message("Editing cancelled.".into());
        }
    });
}

/// Formats a micro-unit cap as dollars for the routine form.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn dollars_from_micros(micros: i64) -> String {
    let whole = micros / 1_000_000;
    let fraction = micros % 1_000_000;
    if fraction == 0 {
        return whole.to_string();
    }
    let digits = format!("{fraction:06}");
    format!("{whole}.{}", digits.trim_end_matches('0'))
}

#[allow(unused_variables)]
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn wire_workspace_permissions_toggle(
    window: &AppWindow,
    data_dir: &Path,
    slot: &Arc<Mutex<Embedded>>,
    workspace: &Arc<Mutex<Workspace>>,
    providers: &Arc<Mutex<Vec<hub::ProviderInfo>>>,
    teams_cache: &Arc<Mutex<Vec<hub::TeamInfo>>>,
) {
    window.on_permissions_toggle({
        let weak = window.as_weak();
        let slot = Arc::clone(slot);
        let workspace = Arc::clone(workspace);
        move || {
            let address = slot.lock().expect("the address lock").address.clone();
            let (name, next) = {
                let state = workspace.lock().expect("the workspace lock");
                let Some(bot) = state.bots.get(state.selected) else {
                    return;
                };
                let next = if bot.is_full() { "ask" } else { "full" };
                (bot.name.clone(), next)
            };
            let outcome = block_on(hub::save_privilege_mode(&address, &name, next));
            let Some(window) = weak.upgrade() else {
                return;
            };
            match outcome {
                Ok(mode) => {
                    {
                        let mut state = workspace.lock().expect("the workspace lock");
                        let selected = state.selected;
                        if let Some(bot) = state.bots.get_mut(selected) {
                            bot.permissions = mode.clone();
                        }
                    }
                    paint_bots(&window, &workspace);
                    window.set_chat_message(
                        if mode == "full" {
                            "Full permissions: this bot answers its own requests. Saved as its preference."
                        } else {
                            "Ask: this bot asks before it acts. Saved as its preference."
                        }
                        .into(),
                    );
                }
                Err(error) => window.set_chat_message(error.message().into()),
            }
        }
    });
}

#[allow(unused_variables)]
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn wire_workspace_network_save(
    window: &AppWindow,
    data_dir: &Path,
    slot: &Arc<Mutex<Embedded>>,
    workspace: &Arc<Mutex<Workspace>>,
    providers: &Arc<Mutex<Vec<hub::ProviderInfo>>>,
    teams_cache: &Arc<Mutex<Vec<hub::TeamInfo>>>,
) {
    window.on_network_save({
        let weak = window.as_weak();
        let slot = Arc::clone(slot);
        move |client_id, secret, dns_name| {
            let Some(window) = weak.upgrade() else {
                return;
            };
            let address = slot.lock().expect("the address lock").address.clone();
            if address.is_empty() {
                return;
            }
            window.set_network_busy(true);
            let weak = weak.clone();
            let slot = Arc::clone(&slot);
            let (client_id, secret, dns_name) = (
                client_id.to_string(),
                secret.to_string(),
                dns_name.to_string(),
            );
            std::thread::spawn(move || {
                let outcome = block_on(hub::save_network(
                    &address,
                    "configure",
                    &hub::NetworkFields {
                        client_id,
                        secret,
                        dns_name,
                        ..hub::NetworkFields::default()
                    },
                ));
                let _ = slint::invoke_from_event_loop(move || {
                    let Some(window) = weak.upgrade() else {
                        return;
                    };
                    window.set_network_busy(false);
                    match outcome {
                        Ok(_) => {
                            // The secret is not kept in the field: it is sealed in the hub now, and a
                            // field that still held it would be sent again on the next save.
                            window.set_network_secret(slint::SharedString::default());
                            window.set_network_message("Credential recorded.".into());
                            paint_network(&window, &slot);
                        }
                        Err(error) => window.set_network_message(error.message().into()),
                    }
                });
            });
        }
    });
}

#[allow(unused_variables)]
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn wire_workspace_network_discover(
    window: &AppWindow,
    data_dir: &Path,
    slot: &Arc<Mutex<Embedded>>,
    workspace: &Arc<Mutex<Workspace>>,
    providers: &Arc<Mutex<Vec<hub::ProviderInfo>>>,
    teams_cache: &Arc<Mutex<Vec<hub::TeamInfo>>>,
) {
    window.on_network_discover({
        let weak = window.as_weak();
        let slot = Arc::clone(slot);
        move || discover_network(weak.clone(), Arc::clone(&slot))
    });
}

/// Asks Tailscale which machines are on the network, then draws them.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn discover_network(weak: slint::Weak<AppWindow>, slot: Arc<Mutex<Embedded>>) {
    let Some(window) = weak.upgrade() else {
        return;
    };
    let address = slot.lock().expect("the address lock").address.clone();
    if address.is_empty() {
        return;
    }
    window.set_network_busy(true);
    window.set_network_message("Asking Tailscale for this network's machines…".into());
    std::thread::spawn(move || {
        let outcome = block_on(hub::save_network(
            &address,
            "discover",
            &hub::NetworkFields::default(),
        ));
        let _ = slint::invoke_from_event_loop(move || {
            let Some(window) = weak.upgrade() else {
                return;
            };
            window.set_network_busy(false);
            match outcome {
                Ok(changed) => apply_network_discovery(&window, changed),
                Err(error) => {
                    window.set_network_message(error.message().into());
                    window.set_machines_message(slint::SharedString::default());
                }
            }
        });
    });
}

/// Draws the machines a discovery found and the sentence that explains the result.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn apply_network_discovery(window: &AppWindow, changed: hub::NetworkChange) {
    let rows: Vec<MachineRow> = changed
        .machines
        .iter()
        .map(|machine| MachineRow {
            name: if machine.hostname.is_empty() {
                machine.fqdn.clone().into()
            } else {
                machine.hostname.clone().into()
            },
            detail: format!("{} · {}", machine.os, machine.fqdn).into(),
            node: machine.node_id.clone().into(),
            fqdn: machine.fqdn.clone().into(),
        })
        .collect();
    let count = rows.len();
    window.set_machines(slint::ModelRc::new(slint::VecModel::from(rows)));
    // The suffix is derived from the names, so an empty field can be filled in rather than typed; a
    // field somebody filled in is left alone.
    if window.get_network_dns().is_empty() && !changed.suffix.is_empty() {
        window.set_network_dns(changed.suffix.clone().into());
    }
    window.set_machines_message(
        if count == 0 {
            "This network has no machines on it yet. Join one and look again.".to_owned()
        } else if count == 1 {
            "1 machine. Choose it in a team to make that team reachable.".to_owned()
        } else {
            format!("{count} machines. Choose one in a team to make that team reachable.")
        }
        .into(),
    );
    window.set_network_message(
        if changed.suffix.is_empty() {
            "The machines were listed.".to_owned()
        } else {
            format!("Machines found on {}.", changed.suffix)
        }
        .into(),
    );
}

#[allow(unused_variables)]
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn wire_workspace_network_code(
    window: &AppWindow,
    data_dir: &Path,
    slot: &Arc<Mutex<Embedded>>,
    workspace: &Arc<Mutex<Workspace>>,
    providers: &Arc<Mutex<Vec<hub::ProviderInfo>>>,
    teams_cache: &Arc<Mutex<Vec<hub::TeamInfo>>>,
) {
    window.on_network_code({
        let weak = window.as_weak();
        let slot = Arc::clone(slot);
        move || {
            let Some(window) = weak.upgrade() else {
                return;
            };
            let address = slot.lock().expect("the address lock").address.clone();
            if address.is_empty() {
                return;
            }
            window.set_network_busy(true);
            let weak = weak.clone();
            std::thread::spawn(move || {
                let outcome = block_on(hub::save_network(
                    &address,
                    "code",
                    &hub::NetworkFields::default(),
                ));
                let _ = slint::invoke_from_event_loop(move || {
                    let Some(window) = weak.upgrade() else {
                        return;
                    };
                    window.set_network_busy(false);
                    match outcome {
                        Ok(changed) => match changed.code {
                            Some(code) => {
                                let command = format!("tailscale up --auth-key={}", code.key);
                                paint_code(&window, &code.key, &command);
                                window.set_network_message(
                                    "A join code is made once and expires; it is not stored."
                                        .into(),
                                );
                            }
                            None => window.set_network_message(
                                "The hub made no code; check the credential.".into(),
                            ),
                        },
                        Err(error) => window.set_network_message(error.message().into()),
                    }
                });
            });
        }
    });
}

#[allow(unused_variables)]
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn wire_workspace_team_create(
    window: &AppWindow,
    data_dir: &Path,
    slot: &Arc<Mutex<Embedded>>,
    workspace: &Arc<Mutex<Workspace>>,
    providers: &Arc<Mutex<Vec<hub::ProviderInfo>>>,
    teams_cache: &Arc<Mutex<Vec<hub::TeamInfo>>>,
) {
    window.on_team_create({
        let weak = window.as_weak();
        let slot = Arc::clone(slot);
        let teams_cache = Arc::clone(teams_cache);
        move |name| {
            save_team(&weak, &slot, &teams_cache, "create", "", "", name.as_str());
        }
    });
}

#[allow(unused_variables)]
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn wire_workspace_team_chosen(
    window: &AppWindow,
    data_dir: &Path,
    slot: &Arc<Mutex<Embedded>>,
    workspace: &Arc<Mutex<Workspace>>,
    providers: &Arc<Mutex<Vec<hub::ProviderInfo>>>,
    teams_cache: &Arc<Mutex<Vec<hub::TeamInfo>>>,
) {
    window.on_team_chosen({
        let weak = window.as_weak();
        let slot = Arc::clone(slot);
        let teams = Arc::clone(teams_cache);
        move |index| {
            let Ok(index) = usize::try_from(index) else {
                return;
            };
            if let Some(window) = weak.upgrade() {
                let list = teams.lock().expect("the team cache").clone();
                paint_teams(&window, &list, index);
            }
            let _ = &slot;
        }
    });
}

#[allow(unused_variables)]
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn wire_workspace_team_add_member(
    window: &AppWindow,
    data_dir: &Path,
    slot: &Arc<Mutex<Embedded>>,
    workspace: &Arc<Mutex<Workspace>>,
    providers: &Arc<Mutex<Vec<hub::ProviderInfo>>>,
    teams_cache: &Arc<Mutex<Vec<hub::TeamInfo>>>,
) {
    window.on_team_add_member({
        let weak = window.as_weak();
        let slot = Arc::clone(slot);
        let teams_cache = Arc::clone(teams_cache);
        move |team, username| {
            save_team(
                &weak,
                &slot,
                &teams_cache,
                "add-member",
                team.as_str(),
                username.as_str(),
                "",
            );
        }
    });
}

#[allow(unused_variables)]
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn wire_workspace_team_invite(
    window: &AppWindow,
    data_dir: &Path,
    slot: &Arc<Mutex<Embedded>>,
    workspace: &Arc<Mutex<Workspace>>,
    providers: &Arc<Mutex<Vec<hub::ProviderInfo>>>,
    teams_cache: &Arc<Mutex<Vec<hub::TeamInfo>>>,
) {
    window.on_team_invite({
        let weak = window.as_weak();
        let slot = Arc::clone(slot);
        let teams_cache = Arc::clone(teams_cache);
        move |team| {
            let address = slot.lock().expect("the address lock").address.clone();
            if address.is_empty() {
                return;
            }
            let weak = weak.clone();
            let cache = Arc::clone(&teams_cache);
            let team = team.to_string();
            std::thread::spawn(move || {
                let outcome = block_on(hub::invite_to_team(&address, &team, ""));
                let _ = slint::invoke_from_event_loop(move || {
                    let Some(window) = weak.upgrade() else {
                        return;
                    };
                    match outcome {
                        Ok((teams, issued)) => {
                            *cache.lock().expect("the team cache") = teams.clone();
                            let selected = window.get_team_index().try_into().unwrap_or(0);
                            paint_teams(&window, &teams, selected);
                            // The one time the link is in the window. A redraw does not repeat it,
                            // because the hub has only its hash.
                            window.set_team_token(issued.token.into());
                            window.set_teams_message("Invitation created. It works once.".into());
                        }
                        Err(error) => window.set_teams_message(error.message().into()),
                    }
                });
            });
        }
    });
}

#[allow(unused_variables)]
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn wire_workspace_team_accept(
    window: &AppWindow,
    data_dir: &Path,
    slot: &Arc<Mutex<Embedded>>,
    workspace: &Arc<Mutex<Workspace>>,
    providers: &Arc<Mutex<Vec<hub::ProviderInfo>>>,
    teams_cache: &Arc<Mutex<Vec<hub::TeamInfo>>>,
) {
    window.on_team_accept({
        let weak = window.as_weak();
        let slot = Arc::clone(slot);
        let teams_cache = Arc::clone(teams_cache);
        move |token| {
            let address = slot.lock().expect("the address lock").address.clone();
            if address.is_empty() {
                return;
            }
            let weak = weak.clone();
            let cache = Arc::clone(&teams_cache);
            let token = token.to_string();
            std::thread::spawn(move || {
                let outcome = block_on(hub::accept_invitation(&address, &token));
                let _ = slint::invoke_from_event_loop(move || {
                    let Some(window) = weak.upgrade() else {
                        return;
                    };
                    match outcome {
                        Ok((teams, _)) => {
                            *cache.lock().expect("the team cache") = teams.clone();
                            let selected = window.get_team_index().try_into().unwrap_or(0);
                            paint_teams(&window, &teams, selected);
                            window.set_teams_message("Joined.".into());
                        }
                        // The store answers one sentence for expired, used, and revoked, because a
                        // caller holding a bad token is told nothing it can use.
                        Err(error) => window.set_teams_message(error.message().into()),
                    }
                });
            });
        }
    });
}

#[allow(unused_variables)]
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn wire_workspace_team_revoke(
    window: &AppWindow,
    data_dir: &Path,
    slot: &Arc<Mutex<Embedded>>,
    workspace: &Arc<Mutex<Workspace>>,
    providers: &Arc<Mutex<Vec<hub::ProviderInfo>>>,
    teams_cache: &Arc<Mutex<Vec<hub::TeamInfo>>>,
) {
    window.on_team_revoke({
        let weak = window.as_weak();
        let slot = Arc::clone(slot);
        let teams_cache = Arc::clone(teams_cache);
        move |invitation| {
            let address = slot.lock().expect("the address lock").address.clone();
            if address.is_empty() {
                return;
            }
            let weak = weak.clone();
            let cache = Arc::clone(&teams_cache);
            let invitation = invitation.to_string();
            std::thread::spawn(move || {
                let outcome = block_on(hub::revoke_invitation(&address, &invitation));
                let _ = slint::invoke_from_event_loop(move || {
                    let Some(window) = weak.upgrade() else {
                        return;
                    };
                    match outcome {
                        Ok((teams, _)) => {
                            *cache.lock().expect("the team cache") = teams.clone();
                            let selected = window.get_team_index().try_into().unwrap_or(0);
                            paint_teams(&window, &teams, selected);
                            window.set_teams_message("Invitation revoked.".into());
                        }
                        Err(error) => window.set_teams_message(error.message().into()),
                    }
                });
            });
        }
    });
}

#[allow(unused_variables)]
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn wire_workspace_team_remove_member(
    window: &AppWindow,
    data_dir: &Path,
    slot: &Arc<Mutex<Embedded>>,
    workspace: &Arc<Mutex<Workspace>>,
    providers: &Arc<Mutex<Vec<hub::ProviderInfo>>>,
    teams_cache: &Arc<Mutex<Vec<hub::TeamInfo>>>,
) {
    window.on_team_remove_member({
        let weak = window.as_weak();
        let slot = Arc::clone(slot);
        let teams_cache = Arc::clone(teams_cache);
        move |team, username| {
            save_team(
                &weak,
                &slot,
                &teams_cache,
                "remove-member",
                team.as_str(),
                username.as_str(),
                "",
            );
        }
    });
}

#[allow(unused_variables)]
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn wire_workspace_team_set_node(
    window: &AppWindow,
    data_dir: &Path,
    slot: &Arc<Mutex<Embedded>>,
    workspace: &Arc<Mutex<Workspace>>,
    providers: &Arc<Mutex<Vec<hub::ProviderInfo>>>,
    teams_cache: &Arc<Mutex<Vec<hub::TeamInfo>>>,
) {
    window.on_team_set_node({
        let weak = window.as_weak();
        let slot = Arc::clone(slot);
        let teams_cache = Arc::clone(teams_cache);
        move |team, node, dns_name| {
            save_network_change(
                &weak,
                &slot,
                &teams_cache,
                "team-node",
                team.as_str(),
                node.as_str(),
                dns_name.as_str(),
            );
        }
    });
}

#[allow(unused_variables)]
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn wire_workspace_team_share(
    window: &AppWindow,
    data_dir: &Path,
    slot: &Arc<Mutex<Embedded>>,
    workspace: &Arc<Mutex<Workspace>>,
    providers: &Arc<Mutex<Vec<hub::ProviderInfo>>>,
    teams_cache: &Arc<Mutex<Vec<hub::TeamInfo>>>,
) {
    window.on_team_share({
        let weak = window.as_weak();
        let slot = Arc::clone(slot);
        let teams_cache = Arc::clone(teams_cache);
        move |team, email| {
            save_network_change(
                &weak,
                &slot,
                &teams_cache,
                "share",
                team.as_str(),
                "",
                email.as_str(),
            );
        }
    });
}

#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn save_network_change(
    weak: &slint::Weak<AppWindow>,
    slot: &Arc<Mutex<Embedded>>,
    cache: &Arc<Mutex<Vec<hub::TeamInfo>>>,
    action: &str,
    team: &str,
    node: &str,
    dns_name: &str,
) {
    let address = slot.lock().expect("the address lock").address.clone();
    if address.is_empty() {
        return;
    }
    let weak = weak.clone();
    let cache = Arc::clone(cache);
    let action = action.to_owned();
    let team = team.to_owned();
    let node = node.to_owned();
    let dns_name = dns_name.to_owned();
    std::thread::spawn(move || {
        let fields = if action == "share" {
            hub::NetworkFields {
                team,
                email: dns_name,
                ..hub::NetworkFields::default()
            }
        } else {
            hub::NetworkFields {
                team,
                code: node,
                dns_name,
                ..hub::NetworkFields::default()
            }
        };
        let outcome = block_on(async {
            let changed = hub::save_network(&address, &action, &fields).await?;
            // The teams route is what the panel draws from, and it carries the node and the shares,
            // so a change is followed by one read rather than by patching the cached rows here.
            let teams = hub::teams(&address).await?;
            Ok::<_, aerie_core::AerieError>((changed, teams))
        });
        let _ = slint::invoke_from_event_loop(move || {
            let Some(window) = weak.upgrade() else {
                return;
            };
            match outcome {
                Ok((changed, teams)) => {
                    *cache.lock().expect("the team cache") = teams.clone();
                    let selected = window.get_team_index().try_into().unwrap_or(0);
                    paint_teams(&window, &teams, selected);
                    // After the redraw, because a redraw is what clears a one-time value.
                    if !changed.share.is_empty() {
                        window.set_team_share_link(changed.share.into());
                    }
                    window.set_teams_message(slint::SharedString::default());
                }
                Err(error) => window.set_teams_message(error.message().into()),
            }
        });
    });
}

/// Sends one team change and paints the result, saying why when the hub refuses.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn save_team(
    weak: &slint::Weak<AppWindow>,
    slot: &Arc<Mutex<Embedded>>,
    cache: &Arc<Mutex<Vec<hub::TeamInfo>>>,
    action: &str,
    team: &str,
    username: &str,
    name: &str,
) {
    let address = slot.lock().expect("the address lock").address.clone();
    if address.is_empty() {
        return;
    }
    let weak = weak.clone();
    let cache = Arc::clone(cache);
    let action = action.to_owned();
    let team = team.to_owned();
    let username = username.to_owned();
    let name = name.to_owned();
    std::thread::spawn(move || {
        let outcome = block_on(hub::save_team(&address, &action, &team, &username, &name));
        let _ = slint::invoke_from_event_loop(move || {
            let Some(window) = weak.upgrade() else {
                return;
            };
            match outcome {
                Ok(teams) => {
                    *cache.lock().expect("the team cache") = teams.clone();
                    // A create selects the team it made; anything else keeps the current one.
                    let selected = if action == "create" {
                        teams
                            .iter()
                            .position(|entry| entry.name == name)
                            .unwrap_or(0)
                    } else {
                        window.get_team_index().try_into().unwrap_or(0)
                    };
                    paint_teams(&window, &teams, selected);
                    window.set_teams_message(slint::SharedString::default());
                }
                Err(error) => window.set_teams_message(error.message().into()),
            }
        });
    });
}

#[allow(unused_variables)]
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn wire_workspace_team_grant_role(
    window: &AppWindow,
    data_dir: &Path,
    slot: &Arc<Mutex<Embedded>>,
    workspace: &Arc<Mutex<Workspace>>,
    providers: &Arc<Mutex<Vec<hub::ProviderInfo>>>,
    teams_cache: &Arc<Mutex<Vec<hub::TeamInfo>>>,
) {
    window.on_team_grant_role({
        let weak = window.as_weak();
        let slot = Arc::clone(slot);
        let teams_cache = Arc::clone(teams_cache);
        move |team, member, role, scope, scope_id| {
            save_team_role(
                &weak,
                &slot,
                &teams_cache,
                true,
                team.as_str(),
                member.as_str(),
                role.as_str(),
                scope.as_str(),
                scope_id.as_str(),
            );
        }
    });
}

#[allow(unused_variables)]
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn wire_workspace_team_revoke_role(
    window: &AppWindow,
    data_dir: &Path,
    slot: &Arc<Mutex<Embedded>>,
    workspace: &Arc<Mutex<Workspace>>,
    providers: &Arc<Mutex<Vec<hub::ProviderInfo>>>,
    teams_cache: &Arc<Mutex<Vec<hub::TeamInfo>>>,
) {
    window.on_team_revoke_role({
        let weak = window.as_weak();
        let slot = Arc::clone(slot);
        let teams_cache = Arc::clone(teams_cache);
        move |team, binding| {
            save_team_role(
                &weak,
                &slot,
                &teams_cache,
                false,
                team.as_str(),
                binding.as_str(),
                "",
                "",
                "",
            );
        }
    });
}

/// Grants or revokes one role binding and repaints the selected team.
#[allow(clippy::too_many_arguments)]
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn save_team_role(
    weak: &slint::Weak<AppWindow>,
    slot: &Arc<Mutex<Embedded>>,
    cache: &Arc<Mutex<Vec<hub::TeamInfo>>>,
    grant: bool,
    team: &str,
    member: &str,
    role: &str,
    scope: &str,
    scope_id: &str,
) {
    let address = slot.lock().expect("the address lock").address.clone();
    if address.is_empty() {
        return;
    }
    let weak = weak.clone();
    let cache = Arc::clone(cache);
    let team = team.to_owned();
    let member = member.to_owned();
    let role = role.to_owned();
    let scope = scope.to_owned();
    let scope_id = scope_id.to_owned();
    std::thread::spawn(move || {
        let outcome = if grant {
            block_on(hub::grant_team_role(
                &address, &team, &member, &role, &scope, &scope_id,
            ))
        } else {
            block_on(hub::revoke_team_role(&address, &team, &member))
        };
        let _ = slint::invoke_from_event_loop(move || {
            let Some(window) = weak.upgrade() else {
                return;
            };
            match outcome {
                Ok(list) => {
                    *cache.lock().expect("the team cache") = list.clone();
                    paint_teams(&window, &list, window.get_team_index() as usize);
                    window.set_teams_message(slint::SharedString::default());
                }
                Err(error) => window.set_teams_message(error.message().into()),
            }
        });
    });
}

/// Draws the provider grants and the choices a new one offers.
///
/// The numbers are the store's: usage is the row the next cap check reads, and the terms are the
/// grant's own caps and expiry. Nothing here estimates what a call would cost.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn paint_provider_grants(window: &AppWindow, board: &hub::ProviderGrantBoard) {
    let now = aerie_core::now_unix();
    let rows: Vec<ProviderGrantRow> = board
        .grants
        .iter()
        .map(|grant| ProviderGrantRow {
            id: grant.id.clone().into(),
            provider: grant.provider.clone().into(),
            grantee: format!("{} ({})", grant.grantee, grant.grantee_kind).into(),
            terms: provider_grant_terms(grant, now).into(),
            usage: format!(
                "{} today · {} this month · {} this month",
                fmt_tokens(grant.tokens_today),
                fmt_tokens(grant.tokens_this_month),
                fmt_money(grant.micros_this_month)
            )
            .into(),
            state: if grant.revoked {
                "revoked"
            } else if grant.expired {
                "expired"
            } else {
                "active"
            }
            .into(),
            active: !grant.revoked && !grant.expired,
        })
        .collect();
    window.set_provider_grant_rows(slint::ModelRc::new(slint::VecModel::from(rows)));
    window.set_grant_providers(slint::ModelRc::new(slint::VecModel::from(
        board
            .providers
            .iter()
            .map(|name| slint::SharedString::from(name.clone()))
            .collect::<Vec<_>>(),
    )));
    window.set_grant_teams(slint::ModelRc::new(slint::VecModel::from(
        board
            .teams
            .iter()
            .map(|name| slint::SharedString::from(name.clone()))
            .collect::<Vec<_>>(),
    )));
    window.set_grant_members(slint::ModelRc::new(slint::VecModel::from(
        board
            .members
            .iter()
            .map(|name| slint::SharedString::from(name.clone()))
            .collect::<Vec<_>>(),
    )));
    window.set_provider_grants_message(slint::SharedString::default());
}

/// The one line under a grant: what it may be used for, what it costs, and how long it lasts.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn provider_grant_terms(grant: &hub::ProviderGrantInfo, now: i64) -> String {
    let purposes = if grant.purposes.is_empty() {
        "any purpose".to_owned()
    } else {
        grant.purposes.join(", ")
    };
    let mut caps: Vec<String> = Vec::new();
    if let Some(tokens) = grant.tokens_per_day {
        caps.push(format!("{}/day", fmt_tokens(tokens)));
    }
    if let Some(tokens) = grant.tokens_per_month {
        caps.push(format!("{}/month", fmt_tokens(tokens)));
    }
    if let Some(micros) = grant.micros_per_month {
        caps.push(format!("{}/month", fmt_money(micros)));
    }
    let caps = if caps.is_empty() {
        "no cap".to_owned()
    } else {
        caps.join(" · ")
    };
    let days = ((grant.expires_at - now).max(0) + 86_399) / 86_400;
    format!(
        "{} · {} · {} · {} day{} left",
        grant.models.join(", "),
        purposes,
        caps,
        days,
        if days == 1 { "" } else { "s" }
    )
}

/// Draws the teams, and the members of the chosen one.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn paint_teams(window: &AppWindow, teams: &[hub::TeamInfo], selected: usize) {
    let rows: Vec<TeamRow> = teams.iter().map(team_row).collect();
    let index = selected.min(teams.len().saturating_sub(1));
    let chosen = teams.get(index);
    let members: Vec<MemberRow> = chosen.map(team_members).unwrap_or_default();
    let invitations: Vec<PanelRow> = chosen.map(team_invitations).unwrap_or_default();
    // The team's own network, which is one node shared with each person (ADR 0041).
    let place = chosen.map(hub::TeamInfo::network).unwrap_or_default();
    let shares: Vec<PanelRow> = place
        .shares
        .iter()
        .map(|(email, accepted)| share_row(email, *accepted))
        .collect();
    let roles: Vec<slint::SharedString> = chosen
        .map(|team| team.roles.iter().map(|role| role.clone().into()).collect())
        .unwrap_or_default();
    let member_names: Vec<slint::SharedString> = chosen.map(team_member_names).unwrap_or_default();
    let bindings: Vec<TeamBindingRow> = chosen.map(team_bindings).unwrap_or_default();
    window.set_team_roles(slint::ModelRc::new(slint::VecModel::from(roles)));
    window.set_team_member_names(slint::ModelRc::new(slint::VecModel::from(member_names)));
    window.set_team_bindings(slint::ModelRc::new(slint::VecModel::from(bindings)));
    window.set_team_role_index(0);
    window.set_team_member_index(0);
    window.set_team_node(place.node.into());
    window.set_team_node_name(place.dns_name.into());
    window.set_team_shares(slint::ModelRc::new(slint::VecModel::from(shares)));
    // A link belongs to the action that made it: any redraw means the person has moved on, and a
    // token left on screen is a token somebody else can read.
    window.set_team_token(slint::SharedString::default());
    window.set_team_share_link(slint::SharedString::default());
    window.set_teams(slint::ModelRc::new(slint::VecModel::from(rows)));
    window.set_team_index(i32::try_from(index).unwrap_or(0));
    window.set_team_members(slint::ModelRc::new(slint::VecModel::from(members)));
    window.set_team_invitations(slint::ModelRc::new(slint::VecModel::from(invitations)));
}

/// One row of the team list: the name and a summary of who is in it.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn team_row(team: &hub::TeamInfo) -> TeamRow {
    TeamRow {
        name: team.name.clone().into(),
        detail: team_detail(team).into(),
    }
}

/// The team's summary line: its slug, its network, and its two counts.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn team_detail(team: &hub::TeamInfo) -> String {
    let active = team
        .members
        .iter()
        .filter(|(_, status)| status != "left")
        .count();
    let mut parts = vec![team.slug.clone()];
    if !team.tailnet.is_empty() {
        parts.push(format!("on {}", team.tailnet));
    }
    parts.push(members_label(active));
    parts.push(invitations_label(team.invitations.len()));
    parts.join(" · ")
}

/// "1 member" or "N members", the way the row reads.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn members_label(active: usize) -> String {
    if active == 1 {
        "1 member".to_owned()
    } else {
        format!("{active} members")
    }
}

/// "1 invitation" or "N invitations", the way the row reads.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn invitations_label(count: usize) -> String {
    if count == 1 {
        "1 invitation".to_owned()
    } else {
        format!("{count} invitations")
    }
}

/// The members of the chosen team, as the list draws them.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn team_members(team: &hub::TeamInfo) -> Vec<MemberRow> {
    team.members
        .iter()
        .map(|(name, status)| MemberRow {
            name: name.clone().into(),
            status: status.clone().into(),
        })
        .collect()
}

/// The invitations of the chosen team, as the list draws them.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn team_invitations(team: &hub::TeamInfo) -> Vec<PanelRow> {
    let now = aerie_core::now_unix();
    team.invitations
        .iter()
        .map(|(id, role, expires_at)| invitation_row(role, id, *expires_at, now))
        .collect()
}

/// One invitation: its role, how long it still works, and the identifier a revoke sends.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn invitation_row(role: &str, id: &str, expires_at: i64, now: i64) -> PanelRow {
    // How long it still works, in the largest unit that is still useful: a person deciding whether
    // to send a link cares whether it is days or minutes.
    let left = (expires_at - now).max(0);
    PanelRow {
        title: format!("{role}, {} left", invitation_when(left)).into(),
        // The identifier the revoke sends is carried out of sight: it is not a thing a person
        // reads, and the row's action needs it.
        detail: id.into(),
    }
}

/// How long an invitation has left, in the largest unit that is still useful.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn invitation_when(left: i64) -> String {
    if left >= 172_800 {
        format!("{} days", left / 86_400)
    } else if left >= 3_600 {
        format!("{} hours", left / 3_600)
    } else {
        format!("{} minutes", (left / 60).max(1))
    }
}

/// One share of the team's node, which is either an address or a link.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn share_row(email: &str, accepted: bool) -> PanelRow {
    PanelRow {
        // A share with no address is a link: Tailscale emailed nobody, and the link was shown once
        // for the person to send themselves.
        title: if email.is_empty() {
            "a link you sent".into()
        } else {
            email.into()
        },
        detail: if accepted {
            "accepted".into()
        } else {
            "waiting for them".into()
        },
    }
}

/// The names a member picker offers, which is everyone who has not left.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn team_member_names(team: &hub::TeamInfo) -> Vec<slint::SharedString> {
    team.members
        .iter()
        .filter(|(_, status)| status != "left")
        .map(|(name, _)| name.clone().into())
        .collect()
}

/// The role bindings of the chosen team, as the list draws them.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn team_bindings(team: &hub::TeamInfo) -> Vec<TeamBindingRow> {
    team.bindings
        .iter()
        .map(|binding| TeamBindingRow {
            id: binding.id.clone().into(),
            member: binding.member.clone().into(),
            role: binding.role.clone().into(),
            scope: format!("{} · {}", binding.scope_type, binding.scope_name).into(),
        })
        .collect()
}

/// Draws the network's state: what is configured, this machine's name, and how many teams have a node.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn paint_network(window: &AppWindow, slot: &Arc<Mutex<Embedded>>) {
    let address = slot.lock().expect("the address lock").address.clone();
    if address.is_empty() {
        return;
    }
    match block_on(hub::network(&address)) {
        Ok((info, teams)) => {
            window.set_network_dns(info.dns_name.clone().into());
            window.set_network_client_id(info.client_id.into());
            let networked = teams.iter().filter(|team| !team.node.is_empty()).count();
            let state = if info.configured {
                format!(
                    "connected: {} · {networked} teams with a node",
                    info.dns_name
                )
            } else {
                "no credential: teams work on this machine only".to_owned()
            };
            window.set_network_status(
                if info.device_name.is_empty() {
                    format!("{state} · this machine: {}", info.label)
                } else {
                    format!("{state} · this machine: {}", info.device_name)
                }
                .into(),
            );
        }
        Err(error) => window.set_network_status(error.message().into()),
    }
}

/// Draws a join code and the QR of it, or says why the QR could not be drawn.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn paint_code(window: &AppWindow, code: &str, command: &str) {
    window.set_setup_code_text(code.into());
    let _ = command;
    match qr::render(code, 4) {
        Ok(rendered) => {
            window.set_setup_code_qr(rendered.image);
            window.set_network_message(
                "The QR is the code itself, for a camera to read. It is shown once.".into(),
            );
        }
        // The code is still shown as text, so a QR that cannot be drawn is not a code that is lost.
        Err(error) => window.set_network_message(error.message().into()),
    }
}

/// Reads the usage profile and paints the surfaces its toggles govern.
///
/// A toggle that is off hides a surface and deletes nothing, so a failed read leaves the last answer
/// drawn rather than turning everything off: an unreachable hub must not look like Solo.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn load_profile(
    window: &AppWindow,
    slot: &Arc<Mutex<Embedded>>,
    workspace: &Arc<Mutex<Workspace>>,
) {
    let address = slot.lock().expect("the address lock").address.clone();
    if address.is_empty() {
        return;
    }
    match block_on(hub::profile(&address)) {
        Ok(profile) => {
            {
                let mut state = workspace.lock().expect("the workspace lock");
                state.profile = profile;
            }
            paint_profile(window, workspace);
        }
        Err(error) => window.set_profile_message(error.message().into()),
    }
}

/// Draws what the profile allows: the bot list (squads), the schedule list (routines), and the six
/// switches in Settings. Every toggle hides a surface without deleting its rows; the panel reloads
/// each surface after a switch moves.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn paint_profile(window: &AppWindow, workspace: &Arc<Mutex<Workspace>>) {
    let profile = {
        let mut state = workspace.lock().expect("the workspace lock");
        // A profile with squads off draws one bot, so the selection has to be one that is drawn.
        if !state.profile.squads {
            state.selected = state.selected.min(state.bots.len().saturating_sub(1));
        }
        state.profile.clone()
    };
    window.set_squads_on(profile.squads);
    window.set_routines_on(profile.routines);
    window.set_profile_name(profile.name.into());
    window.set_profile_squads(profile.squads);
    window.set_profile_board(profile.board);
    window.set_profile_routines(profile.routines);
    window.set_profile_workspace(profile.workspace);
    window.set_profile_lab(profile.lab);
    window.set_profile_integrations(profile.integrations);
    window.set_profile_cap_text(profile.cap.to_string().into());
    let offered: Vec<slint::SharedString> = profile
        .offered
        .iter()
        .map(|name| profile_label(name).into())
        .collect();
    let hidden: Vec<slint::SharedString> = profile
        .hidden
        .iter()
        .map(|name| profile_label(name).into())
        .collect();
    window.set_profile_offered_names(slint::ModelRc::new(slint::VecModel::from(offered)));
    window.set_profile_hidden_names(slint::ModelRc::new(slint::VecModel::from(hidden)));
}

/// Connects the Settings "How you work" controls to the hub's profile route.
///
/// The answer is a template and not a mode: picking one copies a starting configuration and creates
/// the bots it names, and changing it never deletes a bot or its history — the hub's answer names
/// what stayed, and that sentence is what the panel shows.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn wire_profile(
    window: &AppWindow,
    slot: &Arc<Mutex<Embedded>>,
    workspace: &Arc<Mutex<Workspace>>,
) {
    window.on_profile_chosen({
        let weak = window.as_weak();
        let slot = Arc::clone(slot);
        let workspace = Arc::clone(workspace);
        move |name| profile_chosen(weak.clone(), &slot, &workspace, name)
    });

    window.on_profile_toggle({
        let weak = window.as_weak();
        let slot = Arc::clone(slot);
        let workspace = Arc::clone(workspace);
        move |surface, on| profile_toggle(weak.clone(), &slot, &workspace, surface, on)
    });

    window.on_profile_cap_set({
        let weak = window.as_weak();
        let slot = Arc::clone(slot);
        let workspace = Arc::clone(workspace);
        move |value| profile_cap_set(weak.clone(), &slot, &workspace, &value)
    });

    window.on_profile_hide({
        let weak = window.as_weak();
        let slot = Arc::clone(slot);
        let workspace = Arc::clone(workspace);
        move |name| profile_hide(weak.clone(), &slot, &workspace, name)
    });

    window.on_profile_show({
        let weak = window.as_weak();
        let slot = Arc::clone(slot);
        let workspace = Arc::clone(workspace);
        move |name| profile_show(weak.clone(), &slot, &workspace, name)
    });

    window.on_profile_promote({
        let weak = window.as_weak();
        let slot = Arc::clone(slot);
        let workspace = Arc::clone(workspace);
        move || profile_promote(weak.clone(), &slot, &workspace)
    });

    window.on_profile_collapse({
        let weak = window.as_weak();
        let slot = Arc::clone(slot);
        let workspace = Arc::clone(workspace);
        move |planner| profile_collapse(weak.clone(), &slot, &workspace, &planner)
    });
}

/// Runs one profile write off the event loop, and applies its answer on the loop.
///
/// Every control on the panel is the same shape: nothing happens without a hub address, the write
/// is a blocking call, and the answer is one profile. The write itself is the argument.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn run_profile_write<F>(
    weak: slint::Weak<AppWindow>,
    slot: &Arc<Mutex<Embedded>>,
    workspace: &Arc<Mutex<Workspace>>,
    write: F,
) where
    F: FnOnce(&str) -> aerie_core::Result<hub::ProfileChange> + Send + 'static,
{
    let address = slot.lock().expect("the address lock").address.clone();
    if address.is_empty() {
        return;
    }
    let slot = Arc::clone(slot);
    let workspace = Arc::clone(workspace);
    std::thread::spawn(move || {
        let outcome = write(&address);
        let _ = slint::invoke_from_event_loop(move || {
            let Some(window) = weak.upgrade() else {
                return;
            };
            apply_profile_change(&window, &slot, &workspace, outcome);
        });
    });
}

/// The profile picker: copies the template the hub names and redraws what it changed.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn profile_chosen(
    weak: slint::Weak<AppWindow>,
    slot: &Arc<Mutex<Embedded>>,
    workspace: &Arc<Mutex<Workspace>>,
    name: slint::SharedString,
) {
    let name = name.to_string();
    run_profile_write(weak, slot, workspace, move |address| {
        block_on(hub::save_profile(address, &name, None))
    });
}

/// The surface toggles: one switch moves one section, and the custom profile is saved with it.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn profile_toggle(
    weak: slint::Weak<AppWindow>,
    slot: &Arc<Mutex<Embedded>>,
    workspace: &Arc<Mutex<Workspace>>,
    surface: slint::SharedString,
    on: bool,
) {
    let address = slot.lock().expect("the address lock").address.clone();
    if address.is_empty() {
        return;
    }
    let mut toggles = {
        let state = workspace.lock().expect("the workspace lock");
        state.profile.clone()
    };
    if !toggle_surface(&mut toggles, surface.as_str(), on) {
        return;
    }
    let workspace = Arc::clone(workspace);
    let slot = Arc::clone(slot);
    std::thread::spawn(move || {
        let outcome = block_on(hub::save_profile(
            &address,
            aerie_store::profiles::CUSTOM,
            Some(&toggles),
        ));
        let _ = slint::invoke_from_event_loop(move || {
            let Some(window) = weak.upgrade() else {
                return;
            };
            apply_profile_toggle(&window, &slot, &workspace, outcome);
        });
    });
}

/// Moves one named toggle on the profile; false when this build did not draw that surface.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn toggle_surface(toggles: &mut hub::ProfileInfo, surface: &str, on: bool) -> bool {
    match surface {
        "squads" => toggles.squads = on,
        "board" => toggles.board = on,
        "routines" => toggles.routines = on,
        "workspace" => toggles.workspace = on,
        "lab" => toggles.lab = on,
        "integrations" => toggles.integrations = on,
        // A surface this build does not know is not one the window drew.
        _ => return false,
    }
    true
}

/// Applies one toggle's answer: the profile, and the two surfaces a switch redraws directly.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn apply_profile_toggle(
    window: &AppWindow,
    slot: &Arc<Mutex<Embedded>>,
    workspace: &Arc<Mutex<Workspace>>,
    outcome: aerie_core::Result<hub::ProfileChange>,
) {
    match outcome {
        Ok(change) => {
            {
                let mut state = workspace.lock().expect("the workspace lock");
                state.profile = change.profile;
            }
            window.set_profile_message(change.message.into());
            paint_profile(window, workspace);
            paint_bots(window, workspace);
            load_squad(window, slot, workspace);
            load_board(window, slot, workspace);
            load_lab(window, slot, workspace);
            load_shared_workspace(window, slot, workspace);
            load_connectors(window, slot);
        }
        Err(error) => window.set_profile_message(error.message().into()),
    }
}

/// Reads the connector board and paints it, including the profile's hidden state.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn load_connectors(window: &AppWindow, slot: &Arc<Mutex<Embedded>>) {
    let address = slot.lock().expect("the address lock").address.clone();
    if address.is_empty() {
        return;
    }
    match block_on(hub::connectors(&address)) {
        Ok(board) => paint_connectors(window, &board),
        Err(error) => window.set_connectors_message(error.message().into()),
    }
}

/// The squad cap control: a whole number, or a sentence saying what the field wants.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn profile_cap_set(
    weak: slint::Weak<AppWindow>,
    slot: &Arc<Mutex<Embedded>>,
    workspace: &Arc<Mutex<Workspace>>,
    value: &slint::SharedString,
) {
    let Ok(cap) = value.trim().parse::<i64>() else {
        if let Some(window) = weak.upgrade() {
            window.set_profile_message("The squad cap is a whole number of one or more.".into());
        }
        return;
    };
    run_profile_write(weak, slot, workspace, move |address| {
        block_on(hub::set_squad_cap(address, cap))
    });
}

/// The hide control: one profile out of the offered list.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn profile_hide(
    weak: slint::Weak<AppWindow>,
    slot: &Arc<Mutex<Embedded>>,
    workspace: &Arc<Mutex<Workspace>>,
    name: slint::SharedString,
) {
    let name = name.to_string();
    run_profile_write(weak, slot, workspace, move |address| {
        block_on(hub::hide_profile(address, &name))
    });
}

/// The show control: one hidden profile back into the offered list.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn profile_show(
    weak: slint::Weak<AppWindow>,
    slot: &Arc<Mutex<Embedded>>,
    workspace: &Arc<Mutex<Workspace>>,
    name: slint::SharedString,
) {
    let name = name.to_string();
    run_profile_write(weak, slot, workspace, move |address| {
        block_on(hub::show_profile(address, &name))
    });
}

/// The promote control: the stored custom profile becomes a named one.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn profile_promote(
    weak: slint::Weak<AppWindow>,
    slot: &Arc<Mutex<Embedded>>,
    workspace: &Arc<Mutex<Workspace>>,
) {
    run_profile_write(weak, slot, workspace, |address| {
        block_on(hub::promote_profile(address))
    });
}

/// The collapse control: the planner's open work is folded back into it.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn profile_collapse(
    weak: slint::Weak<AppWindow>,
    slot: &Arc<Mutex<Embedded>>,
    workspace: &Arc<Mutex<Workspace>>,
    planner: &slint::SharedString,
) {
    let planner = planner.trim().to_owned();
    if planner.is_empty() {
        if let Some(window) = weak.upgrade() {
            window.set_profile_message(
                "Collapse needs the planner's name; the open work must already be its own.".into(),
            );
        }
        return;
    }
    run_profile_write(weak, slot, workspace, move |address| {
        block_on(hub::collapse_profile(address, &planner))
    });
}

/// Applies one profile answer to the window: the stored profile, its sentence, and every surface
/// whose toggle may have moved. Shared by the answer, the cap, promote, and collapse.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn apply_profile_change(
    window: &AppWindow,
    slot: &Arc<Mutex<Embedded>>,
    workspace: &Arc<Mutex<Workspace>>,
    outcome: aerie_core::Result<hub::ProfileChange>,
) {
    match outcome {
        Ok(change) => {
            {
                let mut state = workspace.lock().expect("the workspace lock");
                state.profile = change.profile.clone();
            }
            window.set_profile_message(change.message.into());
            paint_profile(window, workspace);
            // A profile or a squad action can change which squad the column and board draw.
            load_squad(window, slot, workspace);
            load_board(window, slot, workspace);
            load_lab(window, slot, workspace);
            load_shared_workspace(window, slot, workspace);
            load_connectors(window, slot);
            load_bots(window, slot, workspace);
        }
        Err(error) => window.set_profile_message(error.message().into()),
    }
}
///
/// A squad is the set of bots that share a board (§7.15), so drawing a bot from another squad in this
/// column would be drawing a worker who cannot take this board's work. With squads off — the solo
/// product — there is no squad and the column is every bot, which is what it was before membership.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn drawn_bots(
    bots: Vec<hub::BotInfo>,
    profile: &hub::ProfileInfo,
    squad: &hub::SquadInfo,
) -> Vec<hub::BotInfo> {
    if !profile.squads || !squad.on || squad.id.is_empty() {
        return bots;
    }
    bots.into_iter()
        .filter(|bot| squad.members.iter().any(|member| member.name == bot.name))
        .collect()
}

/// Draws the squad panel: the squads a person can pick, the selected one's bots, and what each one
/// does there.
///
/// The supervisor is a word on one row rather than a switch, because §7.15 gives a squad exactly one
/// and the store refuses a second in a sentence naming the one already there.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn paint_squad(window: &AppWindow, squad: &hub::SquadInfo) {
    let names: Vec<slint::SharedString> = squad
        .squads
        .iter()
        .map(|known| known.name.clone().into())
        .collect();
    let index = squad
        .squads
        .iter()
        .position(|known| known.id == squad.id)
        .and_then(|index| i32::try_from(index).ok())
        .unwrap_or(0);
    let rows: Vec<SquadRow> = squad
        .members
        .iter()
        .map(|member| SquadRow {
            name: member.name.clone().into(),
            role: member.role.clone().into(),
            supervisor: member.supervisor,
        })
        .collect();
    let roles: Vec<slint::SharedString> =
        squad.roles.iter().map(|role| role.clone().into()).collect();
    window.set_squad_on(squad.on);
    window.set_squad_names(slint::ModelRc::new(slint::VecModel::from(names)));
    window.set_squad_index(index);
    window.set_squad_members(slint::ModelRc::new(slint::VecModel::from(rows)));
    window.set_squad_roles(slint::ModelRc::new(slint::VecModel::from(roles)));
    window.set_squad_message(squad.message.clone().into());
}

/// Reads the selected squad and paints it.
///
/// The squad is read before the bots and the board because both draw the selected one: the bots the
/// column lists are its members, and the board it draws is its board.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn load_squad(window: &AppWindow, slot: &Arc<Mutex<Embedded>>, workspace: &Arc<Mutex<Workspace>>) {
    let address = slot.lock().expect("the address lock").address.clone();
    if address.is_empty() {
        return;
    }
    let selected = {
        let state = workspace.lock().expect("the workspace lock");
        state.squad.id.clone()
    };
    match block_on(hub::squad(&address, &selected)) {
        Ok(squad) => {
            {
                let mut state = workspace.lock().expect("the workspace lock");
                state.squad = squad;
            }
            let squad = {
                let state = workspace.lock().expect("the workspace lock");
                state.squad.clone()
            };
            paint_squad(window, &squad);
        }
        // A hub that cannot be asked is a line on the surface, not a silently empty squad.
        Err(error) => window.set_squad_message(error.message().into()),
    }
    // Groups belong to the selected squad, so they are re-read whenever the squad is. A group
    // surface that kept the previous squad's names would name recipients the bot cannot reach.
    load_message_groups(window, slot, workspace);
}

/// Connects the squad panel to the hub's `/squad` route.
///
/// Every callback reports one action and redraws from the hub's answer, so the panel, the column, and
/// the board cannot disagree about who is in the squad. A refusal is the hub's sentence, drawn where
/// the panel is rather than swallowed.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn wire_squad(window: &AppWindow, slot: &Arc<Mutex<Embedded>>, workspace: &Arc<Mutex<Workspace>>) {
    // One shape for the four callbacks: send the action, then redraw what depends on membership.
    let report = {
        let weak = window.as_weak();
        let slot = Arc::clone(slot);
        let workspace = Arc::clone(workspace);
        move |action: &'static str, bot: String, role: String| {
            let address = slot.lock().expect("the address lock").address.clone();
            if address.is_empty() {
                return;
            }
            let squad = {
                let state = workspace.lock().expect("the workspace lock");
                state.squad.id.clone()
            };
            let weak = weak.clone();
            let slot = Arc::clone(&slot);
            let workspace = Arc::clone(&workspace);
            std::thread::spawn(move || {
                let outcome = block_on(hub::save_squad(&address, &squad, action, &bot, &role));
                let _ = slint::invoke_from_event_loop(move || {
                    let Some(window) = weak.upgrade() else {
                        return;
                    };
                    match outcome {
                        Ok(squad) => {
                            window.set_squad_message(squad.message.clone().into());
                            {
                                let mut state = workspace.lock().expect("the workspace lock");
                                state.squad = squad.clone();
                            }
                            paint_squad(&window, &squad);
                            // The column and the board are the squad's, so both are re-read from
                            // the same answer the change came from.
                            load_bots(&window, &slot, &workspace);
                            load_board(&window, &slot, &workspace);
                            load_shared_workspace(&window, &slot, &workspace);
                        }
                        Err(error) => window.set_squad_message(error.message().into()),
                    }
                });
            });
        }
    };

    window.on_squad_chosen({
        let weak = window.as_weak();
        let slot = Arc::clone(slot);
        let workspace = Arc::clone(workspace);
        move |index| {
            let Ok(index) = usize::try_from(index) else {
                return;
            };
            let selected = {
                let state = workspace.lock().expect("the workspace lock");
                state.squad.squads.get(index).map(|squad| squad.id.clone())
            };
            let Some(selected) = selected else {
                return;
            };
            {
                let mut state = workspace.lock().expect("the workspace lock");
                state.squad.id = selected;
            }
            let Some(window) = weak.upgrade() else {
                return;
            };
            load_squad(&window, &slot, &workspace);
            load_board(&window, &slot, &workspace);
            load_shared_workspace(&window, &slot, &workspace);
            load_bots(&window, &slot, &workspace);
        }
    });

    window.on_squad_create({
        let weak = window.as_weak();
        let slot = Arc::clone(slot);
        let workspace = Arc::clone(workspace);
        move |name| {
            let name = name.trim().to_owned();
            if name.is_empty() {
                return;
            }
            let address = slot.lock().expect("the address lock").address.clone();
            if address.is_empty() {
                return;
            }
            let weak = weak.clone();
            let slot = Arc::clone(&slot);
            let workspace = Arc::clone(&workspace);
            std::thread::spawn(move || {
                let outcome = block_on(hub::create_squad(&address, &name));
                let _ = slint::invoke_from_event_loop(move || {
                    let Some(window) = weak.upgrade() else {
                        return;
                    };
                    match outcome {
                        Ok(squad) => {
                            window.set_squad_message(squad.message.clone().into());
                            window.set_squad_name("".into());
                            {
                                let mut state = workspace.lock().expect("the workspace lock");
                                state.squad = squad.clone();
                            }
                            paint_squad(&window, &squad);
                            // The new squad is selected, so the column, the board, and the shared
                            // workspace all change with it.
                            load_bots(&window, &slot, &workspace);
                            load_board(&window, &slot, &workspace);
                            load_shared_workspace(&window, &slot, &workspace);
                        }
                        Err(error) => window.set_squad_message(error.message().into()),
                    }
                });
            });
        }
    });

    window.on_squad_create_role({
        let weak = window.as_weak();
        let slot = Arc::clone(slot);
        let workspace = Arc::clone(workspace);
        move |name| {
            let name = name.trim().to_owned();
            if name.is_empty() {
                return;
            }
            let address = slot.lock().expect("the address lock").address.clone();
            if address.is_empty() {
                return;
            }
            let squad = {
                let state = workspace.lock().expect("the workspace lock");
                state.squad.id.clone()
            };
            let weak = weak.clone();
            let workspace = Arc::clone(&workspace);
            std::thread::spawn(move || {
                let outcome = block_on(hub::create_squad_role(&address, &squad, &name));
                let _ = slint::invoke_from_event_loop(move || {
                    let Some(window) = weak.upgrade() else {
                        return;
                    };
                    match outcome {
                        Ok(squad) => {
                            window.set_squad_message(squad.message.clone().into());
                            window.set_squad_role_name("".into());
                            {
                                let mut state = workspace.lock().expect("the workspace lock");
                                state.squad = squad.clone();
                            }
                            paint_squad(&window, &squad);
                        }
                        Err(error) => window.set_squad_message(error.message().into()),
                    }
                });
            });
        }
    });

    window.on_squad_add({
        let report = report.clone();
        move |name| report("join", name.to_string(), String::new())
    });
    window.on_squad_set_role({
        let report = report.clone();
        move |name, role| report("role", name.to_string(), role.to_string())
    });
    window.on_squad_supervisor({
        let report = report.clone();
        move |name| report("supervisor", name.to_string(), String::new())
    });
    window.on_squad_remove({
        let report = report;
        move |name| report("remove", name.to_string(), String::new())
    });
}

/// Draws the selected squad's message groups and their members.
///
/// A group is a recipient list, not a permission: the names here are the ones `send_message` may
/// address with `to_group`, and the gate still decides whether the message is sent.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn paint_message_groups(window: &AppWindow, groups: &hub::MessageGroups) {
    let names: Vec<slint::SharedString> = groups
        .groups
        .iter()
        .map(|group| group.name.clone().into())
        .collect();
    let rows: Vec<MessageGroupRow> = groups
        .groups
        .iter()
        .map(|group| MessageGroupRow {
            name: group.name.clone().into(),
            members: slint::ModelRc::new(slint::VecModel::from(
                group
                    .members
                    .iter()
                    .map(|member| slint::SharedString::from(member.clone()))
                    .collect::<Vec<_>>(),
            )),
        })
        .collect();
    // The picker names a group that is still in the list: a removal can leave its old index past
    // the end, and an index with no group under it would send the change nowhere.
    let index = window.get_group_index();
    let highest = i32::try_from(names.len().saturating_sub(1)).unwrap_or(0);
    window.set_group_index(if names.is_empty() {
        0
    } else {
        index.clamp(0, highest)
    });
    window.set_group_names(slint::ModelRc::new(slint::VecModel::from(names)));
    window.set_message_groups(slint::ModelRc::new(slint::VecModel::from(rows)));
}

/// Reads the selected squad's message groups and paints them.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn load_message_groups(
    window: &AppWindow,
    slot: &Arc<Mutex<Embedded>>,
    workspace: &Arc<Mutex<Workspace>>,
) {
    let address = slot.lock().expect("the address lock").address.clone();
    if address.is_empty() {
        return;
    }
    let squad = {
        let state = workspace.lock().expect("the workspace lock");
        state.squad.id.clone()
    };
    match block_on(hub::message_groups(&address, &squad)) {
        Ok(groups) => {
            window.set_group_message("".into());
            paint_message_groups(window, &groups);
        }
        // A refusal is the hub's sentence, drawn where the group card is.
        Err(error) => window.set_group_message(error.message().into()),
    }
}

/// Connects the message-group card to the hub's `/groups` route.
///
/// Every callback sends one change and redraws from the hub's answer, so the card cannot show a
/// member the store does not have. A refusal is the hub's own sentence.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn wire_message_groups(
    window: &AppWindow,
    slot: &Arc<Mutex<Embedded>>,
    workspace: &Arc<Mutex<Workspace>>,
) {
    window.on_group_create({
        let weak = window.as_weak();
        let slot = Arc::clone(slot);
        let workspace = Arc::clone(workspace);
        move |name| {
            report_group_change(
                weak.clone(),
                &slot,
                &workspace,
                "create",
                name.to_string(),
                String::new(),
            );
        }
    });
    window.on_group_add_member({
        let weak = window.as_weak();
        let slot = Arc::clone(slot);
        let workspace = Arc::clone(workspace);
        move |group, bot| {
            report_group_change(
                weak.clone(),
                &slot,
                &workspace,
                "add-member",
                group.to_string(),
                bot.to_string(),
            );
        }
    });
    window.on_group_remove_member({
        let weak = window.as_weak();
        let slot = Arc::clone(slot);
        let workspace = Arc::clone(workspace);
        move |group, bot| {
            report_group_change(
                weak.clone(),
                &slot,
                &workspace,
                "remove-member",
                group.to_string(),
                bot.to_string(),
            );
        }
    });
    window.on_group_remove({
        let weak = window.as_weak();
        let slot = Arc::clone(slot);
        let workspace = Arc::clone(workspace);
        move |name| {
            report_group_change(
                weak.clone(),
                &slot,
                &workspace,
                "remove",
                name.to_string(),
                String::new(),
            );
        }
    });
}

/// Sends one group change for the selected squad and redraws from the answer.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn report_group_change(
    weak: slint::Weak<AppWindow>,
    slot: &Arc<Mutex<Embedded>>,
    workspace: &Arc<Mutex<Workspace>>,
    action: &'static str,
    name: String,
    bot: String,
) {
    let address = slot.lock().expect("the address lock").address.clone();
    if address.is_empty() {
        return;
    }
    let squad = {
        let state = workspace.lock().expect("the workspace lock");
        state.squad.id.clone()
    };
    std::thread::spawn(move || {
        let outcome = block_on(hub::change_message_group(
            &address, &squad, action, &name, &bot,
        ));
        let _ = slint::invoke_from_event_loop(move || {
            let Some(window) = weak.upgrade() else {
                return;
            };
            match outcome {
                Ok(groups) => {
                    window.set_group_message("".into());
                    // The field that was used is cleared only on success, so a refusal leaves the
                    // words a person can correct in place.
                    if action == "create" {
                        window.set_group_name("".into());
                    }
                    if action == "add-member" {
                        window.set_group_bot("".into());
                    }
                    paint_message_groups(&window, &groups);
                }
                Err(error) => window.set_group_message(error.message().into()),
            }
        });
    });
}

/// Draws the lab: the inventory, each resource's lock, the recorded snapshots, and the sentence the
/// profile or the hub sent.
///
/// A resource that is not an enrolled machine is drawn with "records only" beside its lock, because
/// its lock refuses no dispatched job and a row that implied otherwise would be a lie a person waits
/// on.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn paint_lab(window: &AppWindow, lab: &hub::LabInfo) {
    let rows: Vec<LabRow> = lab
        .resources
        .iter()
        .map(|resource| LabRow {
            name: resource.name.clone().into(),
            detail: format!(
                "{} · {}{}",
                resource.kind,
                resource.status,
                if resource.gateway.configured {
                    String::new()
                } else {
                    " · no gateway adapter".to_owned()
                }
            )
            .into(),
            lock: if resource.lock == "unlocked" {
                "unlocked".to_owned()
            } else {
                format!("{} by {}", resource.lock, resource.lock_owner)
            }
            .into(),
            enforced: resource.enforced,
            retired: resource.status == "retired",
        })
        .collect();
    let now = aerie_core::now_unix();
    let snapshots: Vec<LabSnapshotRow> = lab
        .snapshots
        .as_deref()
        .unwrap_or_default()
        .iter()
        .map(|snapshot| LabSnapshotRow {
            label: snapshot.label.clone().into(),
            hash: snapshot.hash.clone().into(),
            operator: format!(
                "{} · {}",
                snapshot.operator,
                thread::age(snapshot.recorded_at, now)
            )
            .into(),
            baseline: snapshot.baseline,
        })
        .collect();
    // An answer with no `snapshots` key is not "none recorded": say what the hub did.
    let note = if lab.snapshot_resource.is_empty() {
        String::new()
    } else {
        match &lab.snapshots {
            None => "The hub's answer did not list snapshots.".to_owned(),
            Some(rows) if rows.is_empty() => "This resource has recorded no snapshots.".to_owned(),
            Some(_) => String::new(),
        }
    };
    window.set_lab_on(lab.on);
    window.set_lab_rows(slint::ModelRc::new(slint::VecModel::from(rows)));
    window.set_lab_snapshot_resource(lab.snapshot_resource.clone().into());
    window.set_lab_snapshot_rows(slint::ModelRc::new(slint::VecModel::from(snapshots)));
    window.set_lab_snapshot_note(note.into());
    window.set_lab_message(lab.message.clone().into());
}

/// Reads the lab and paints it.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn load_lab(window: &AppWindow, slot: &Arc<Mutex<Embedded>>, workspace: &Arc<Mutex<Workspace>>) {
    let address = slot.lock().expect("the address lock").address.clone();
    if address.is_empty() {
        return;
    }
    let selected = workspace
        .lock()
        .expect("the workspace lock")
        .lab_selected
        .clone();
    match block_on(hub::lab(&address, &selected)) {
        Ok(lab) => {
            {
                let mut state = workspace.lock().expect("the workspace lock");
                state.lab = lab.clone();
            }
            paint_lab(window, &lab);
        }
        // A hub that cannot be asked is a line on the surface, not a silently empty lab.
        Err(error) => window.set_lab_message(error.message().into()),
    }
}

/// Connects the lab panel to the hub's `/lab` route.
///
/// Every callback reports one action and redraws from the hub's answer, so the rows and the locks
/// cannot disagree. A refusal is the hub's sentence, drawn where the panel is rather than swallowed.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn wire_lab(window: &AppWindow, slot: &Arc<Mutex<Embedded>>, workspace: &Arc<Mutex<Workspace>>) {
    window.on_lab_show_snapshots({
        let weak = window.as_weak();
        let slot = Arc::clone(slot);
        let workspace = Arc::clone(workspace);
        move |name| show_lab_snapshots(weak.clone(), &slot, &workspace, name)
    });

    window.on_lab_add({
        let weak = window.as_weak();
        let slot = Arc::clone(slot);
        let workspace = Arc::clone(workspace);
        move |name, kind, owner, access| {
            report_lab_action(
                weak.clone(),
                &slot,
                &workspace,
                serde_json::json!({
                    "action": "add",
                    "name": name.to_string(),
                    "kind": kind.to_string(),
                    "owner": owner.to_string(),
                    "access_path": access.to_string(),
                }),
            );
        }
    });
    window.on_lab_lock({
        let weak = window.as_weak();
        let slot = Arc::clone(slot);
        let workspace = Arc::clone(workspace);
        move |name, owner| {
            report_lab_action(
                weak.clone(),
                &slot,
                &workspace,
                serde_json::json!({
                    "action": "lock",
                    "name": name.to_string(),
                    "owner": owner.to_string(),
                }),
            );
        }
    });
    window.on_lab_unlock({
        let weak = window.as_weak();
        let slot = Arc::clone(slot);
        let workspace = Arc::clone(workspace);
        move |name, owner| {
            report_lab_action(
                weak.clone(),
                &slot,
                &workspace,
                serde_json::json!({
                    "action": "unlock",
                    "name": name.to_string(),
                    "owner": owner.to_string(),
                }),
            );
        }
    });
    window.on_lab_set_status({
        let weak = window.as_weak();
        let slot = Arc::clone(slot);
        let workspace = Arc::clone(workspace);
        move |name, status| {
            report_lab_action(
                weak.clone(),
                &slot,
                &workspace,
                serde_json::json!({
                    "action": if status.as_str() == "retired" { "retire" } else { "restore" },
                    "name": name.to_string(),
                }),
            );
        }
    });
}

/// Reports one lab action, then redraws the lab from the hub's answer.
///
/// The write answers the whole lab, but only a read with `?resource=` carries that resource's
/// snapshots, so the panel's selection is kept across the action.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn report_lab_action(
    weak: slint::Weak<AppWindow>,
    slot: &Arc<Mutex<Embedded>>,
    workspace: &Arc<Mutex<Workspace>>,
    body: serde_json::Value,
) {
    let address = slot.lock().expect("the address lock").address.clone();
    if address.is_empty() {
        return;
    }
    let selected = workspace
        .lock()
        .expect("the workspace lock")
        .lab_selected
        .clone();
    let workspace = Arc::clone(workspace);
    std::thread::spawn(move || {
        let outcome: aerie_core::Result<hub::LabInfo> = block_on(async {
            let saved = hub::save_lab(&address, body).await?;
            if selected.is_empty() {
                return Ok(saved);
            }
            match hub::lab(&address, &selected).await {
                Ok(lab) => Ok(lab),
                Err(_) => Ok(saved),
            }
        });
        let _ = slint::invoke_from_event_loop(move || {
            let Some(window) = weak.upgrade() else {
                return;
            };
            match outcome {
                Ok(lab) => {
                    store_lab(&workspace, &lab);
                    window.set_lab_message(lab.message.clone().into());
                    paint_lab(&window, &lab);
                }
                Err(error) => window.set_lab_message(error.message().into()),
            }
        });
    });
}

/// Reads one resource's snapshots: the selection is moved before the read, so the panel shows it.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn show_lab_snapshots(
    weak: slint::Weak<AppWindow>,
    slot: &Arc<Mutex<Embedded>>,
    workspace: &Arc<Mutex<Workspace>>,
    name: slint::SharedString,
) {
    let name = name.to_string();
    {
        let mut state = workspace.lock().expect("the workspace lock");
        state.lab_selected = name.clone();
    }
    let address = slot.lock().expect("the address lock").address.clone();
    if address.is_empty() {
        return;
    }
    let workspace = Arc::clone(workspace);
    std::thread::spawn(move || {
        let outcome = block_on(hub::lab(&address, &name));
        let _ = slint::invoke_from_event_loop(move || {
            let Some(window) = weak.upgrade() else {
                return;
            };
            match outcome {
                Ok(lab) => {
                    store_lab(&workspace, &lab);
                    paint_lab(&window, &lab);
                }
                Err(error) => window.set_lab_message(error.message().into()),
            }
        });
    });
}

/// Keeps the lab the panel is showing, so a later read can start from it.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn store_lab(workspace: &Arc<Mutex<Workspace>>, lab: &hub::LabInfo) {
    let mut state = workspace.lock().expect("the workspace lock");
    state.lab = lab.clone();
}

/// Reads the bots and paints the left column, then what belongs to the selected one.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn load_bots(window: &AppWindow, slot: &Arc<Mutex<Embedded>>, workspace: &Arc<Mutex<Workspace>>) {
    let address = slot.lock().expect("the address lock").address.clone();
    if address.is_empty() {
        return;
    }
    match block_on(hub::bots(&address)) {
        Ok(bots) => {
            {
                let mut state = workspace.lock().expect("the workspace lock");
                // With squads on, the column is the selected squad's bots: a squad is what the
                // window is looking at, and a bot outside it is not one of its workers. With squads
                // off, or before any squad exists, it is every bot — the solo product.
                let bots = drawn_bots(bots, &state.profile, &state.squad);
                let selected = state.selected.min(bots.len().saturating_sub(1));
                state.bots = bots;
                state.selected = selected;
            }
            paint_bots(window, workspace);
            paint_computer(window, workspace);
            refresh_selected(window, slot, workspace);
        }
        // A hub with no owner has no bots to list, and the window is on the first-run form anyway.
        Err(error) => window.set_chat_message(error.message().into()),
    }
}

/// Draws the calls waiting for an answer, for the selected bot first.
///
/// A card is only ever drawn from a pending request row, which the hub writes when it *holds* a call.
/// That is why a model cannot raise one: text is drawn in the transcript, and this is not the
/// transcript.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
/// Draws the waiting project-fit questions, one card per question.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn paint_project_fit(window: &AppWindow, questions: &[hub::ProjectFitQuestion]) {
    let rows: Vec<ProjectFitRow> = questions
        .iter()
        .map(|question| ProjectFitRow {
            id: question.id.clone().into(),
            project: question.project.clone().into(),
            signal: question.signal.clone().into(),
            category: question.category.clone().into(),
            reason: question.reason.clone().into(),
            switch_to: question
                .alternatives
                .first()
                .cloned()
                .unwrap_or_default()
                .into(),
        })
        .collect();
    window.set_project_fit_rows(slint::ModelRc::new(slint::VecModel::from(rows)));
}

/// Reads the waiting project-fit questions. A hub that cannot be asked draws no card.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn load_project_fit(window: &AppWindow, address: &str) {
    match block_on(hub::project_fit_pending(address)) {
        Ok(questions) => {
            window.set_fit_stale(false);
            paint_project_fit(window, &questions);
        }
        Err(_) => window.set_fit_stale(true),
    }
}

/// The role label for one bot: the selected squad's role wins when it has one, otherwise the
/// installation's bot role. Empty means the installation knows no role for it.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn role_for_bot(state: &Workspace, name: &str) -> String {
    if let Some(member) = state
        .squad
        .members
        .iter()
        .find(|member| member.name == name)
        && !member.role.is_empty()
    {
        return member.role.clone();
    }
    state
        .bots
        .iter()
        .find(|bot| bot.name == name)
        .map(|bot| bot.role.clone())
        .unwrap_or_default()
}

/// True when the selected squad marks this bot as its supervisor.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn supervisor_for_bot(state: &Workspace, name: &str) -> bool {
    state
        .squad
        .members
        .iter()
        .any(|member| member.name == name && member.supervisor)
}

#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn paint_privileges(
    window: &AppWindow,
    rows: &[hub::PrivilegeInfo],
    workspace: &Arc<Mutex<Workspace>>,
) {
    let (selected, roles) = {
        let state = workspace.lock().expect("the workspace lock");
        let selected = state
            .bots
            .get(state.selected)
            .map(|bot| bot.name.clone())
            .unwrap_or_default();
        let roles: Vec<(String, String)> = state
            .bots
            .iter()
            .map(|bot| (bot.name.clone(), role_for_bot(&state, &bot.name)))
            .collect();
        (selected, roles)
    };
    let mut ordered: Vec<&hub::PrivilegeInfo> =
        rows.iter().filter(|row| row.subject == selected).collect();
    ordered.extend(rows.iter().filter(|row| row.subject != selected));
    let drawn: Vec<PrivilegeRow> = ordered
        .into_iter()
        .map(|row| PrivilegeRow {
            id: row.id.clone().into(),
            subject: row.subject.clone().into(),
            role: roles
                .iter()
                .find(|(name, _)| name == &row.subject)
                .map(|(_, role)| role.clone())
                .unwrap_or_default()
                .into(),
            tool: row.tool.clone().into(),
            action: row.action.clone().into(),
            scope: row.scope.clone().into(),
        })
        .collect();
    window.set_privilege_rows(slint::ModelRc::new(slint::VecModel::from(drawn)));
}

/// Draws the grants that stand, newest action first as the hub lists them.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn paint_grants(window: &AppWindow, rows: &[hub::GrantInfo]) {
    let drawn: Vec<GrantRow> = rows
        .iter()
        .map(|row| GrantRow {
            id: row.id.clone().into(),
            subject: row.subject.clone().into(),
            tool: row.tool.clone().into(),
            action: row.action.clone().into(),
            scope: row.scope.clone().into(),
        })
        .collect();
    window.set_grant_rows(slint::ModelRc::new(slint::VecModel::from(drawn)));
}

/// Reads the waiting requests and paints them.
///
/// The turn runs in the hub, so a request can appear at any moment with nothing happening in the
/// window: this is called from a timer as well as after an answer, which is what makes the card show
/// up while the composer is still waiting.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn load_privileges(window: &AppWindow, address: &str, workspace: &Arc<Mutex<Workspace>>) {
    match block_on(hub::privileges(address)) {
        Ok(rows) => {
            window.set_approvals_stale(false);
            paint_privileges(window, &rows, workspace);
        }
        Err(_) => window.set_approvals_stale(true),
    }
}

/// Draws the selected bot's computer: what state its container is in, and why it is not awake.
///
/// The state comes from the bot list the window already read, so it costs no extra call. The message
/// is cleared on every paint, because a refusal is about one press and outliving it would make the
/// panel look broken after the reason had gone.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn paint_computer(window: &AppWindow, workspace: &Arc<Mutex<Workspace>>) {
    let state = workspace.lock().expect("the workspace lock");
    let computer = state
        .bots
        .get(state.selected)
        .map(|bot| bot.computer.clone())
        .unwrap_or_else(|| "asleep".to_owned());
    window.set_computer_state(computer.into());
    window.set_computer_starting(false);
    window.set_computer_message("".into());
}

/// Opens the customize panel on the selected bot, with the mark in the colour it has now.
///
/// A bot with no colour of its own is drawn in the installation's blue, and the panel says so by
/// highlighting the chip whose value is that blue — a bot with no preference and a bot that chose the
/// default look the same because they *are* the same, in the only place it matters.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn open_customize(window: &AppWindow, workspace: &Arc<Mutex<Workspace>>) {
    let (name, color, named, path, network, hosts, image) = {
        let state = workspace.lock().expect("the workspace lock");
        match state.bots.get(state.selected) {
            Some(bot) => (
                bot.name.clone(),
                icon::colour_of(&bot.color),
                bot.workspace.clone(),
                bot.workspace_path.clone(),
                bot.network.clone(),
                bot.network_hosts.clone(),
                bot.image.clone(),
            ),
            None => return,
        }
    };
    window.set_customize_name(name.into());
    window.set_customize_color(color.clone().into());
    window.set_customize_preview(icon::bot(&color));
    window.set_customize_message("".into());
    // The field starts at the name the bot was given, not at the directory: a person who leaves it
    // alone keeps the default, and one who types replaces it.
    window.set_customize_workspace(named.into());
    window.set_customize_workspace_path(path.into());
    window.set_customize_workspace_message("".into());
    window.set_customize_network(network.into());
    window.set_customize_network_hosts(hosts.into());
    window.set_customize_network_message("".into());
    window.set_customize_image(image.into());
    window.set_customize_image_message("".into());
    window.set_customize_open(true);
}

/// Draws the colours a bot's icon can be given, and the installation's own mark.
///
/// The chips are built once: the palette is a constant, and an icon per colour is parsed once and
/// cached by [`crate::icon`]. What changes per bot is which chip is highlighted, which is the model
/// the window already holds.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn paint_marks(window: &AppWindow) {
    let chips: Vec<ColorChip> = icon::PALETTE
        .iter()
        .map(|(name, hex)| ColorChip {
            name: (*name).into(),
            color: (*hex).into(),
            icon: icon::bot(hex),
        })
        .collect();
    window.set_bot_colors(slint::ModelRc::new(slint::VecModel::from(chips)));
    window.set_app_icon(icon::mark());
}

/// Draws the bot column and the phone's picker from one list.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn paint_bots(window: &AppWindow, workspace: &Arc<Mutex<Workspace>>) {
    let state = workspace.lock().expect("the workspace lock");
    let squad_name = if state.profile.squads && state.squad.on {
        state.squad.name.clone()
    } else {
        String::new()
    };
    let rows: Vec<BotRow> = state
        .bots
        .iter()
        .map(|bot| BotRow {
            name: bot.name.clone().into(),
            detail: if !bot.enabled {
                "disabled".to_owned()
            } else if bot.model.is_empty() {
                "the router chooses".to_owned()
            } else {
                bot.model.clone()
            }
            .into(),
            role: role_for_bot(&state, &bot.name).into(),
            squad: squad_name.clone().into(),
            supervisor: supervisor_for_bot(&state, &bot.name),
            icon: icon::bot(&bot.color),
            color: icon::colour_of(&bot.color).into(),
        })
        .collect();
    let names: Vec<slint::SharedString> = state
        .bots
        .iter()
        .map(|bot| bot.name.clone().into())
        .collect();
    let index = i32::try_from(state.selected).unwrap_or(0);
    let model = state
        .bots
        .get(state.selected)
        .map(|bot| bot.model.clone())
        .unwrap_or_default();
    let full = state
        .bots
        .get(state.selected)
        .is_some_and(hub::BotInfo::is_full);
    let selected_name = state
        .bots
        .get(state.selected)
        .map(|bot| bot.name.clone())
        .unwrap_or_default();
    let bot_role = if selected_name.is_empty() {
        String::new()
    } else {
        role_for_bot(&state, &selected_name)
    };
    let bot_squad = if selected_name.is_empty() {
        String::new()
    } else {
        squad_name
    };
    let bot_supervisor = !selected_name.is_empty() && supervisor_for_bot(&state, &selected_name);
    drop(state);
    window.set_bots(slint::ModelRc::new(slint::VecModel::from(rows)));
    window.set_bot_names(slint::ModelRc::new(slint::VecModel::from(names)));
    window.set_bot_index(index);
    window.set_bot_model(model.into());
    window.set_bot_role(bot_role.into());
    window.set_bot_squad(bot_squad.into());
    window.set_bot_supervisor(bot_supervisor);
    paint_permissions(window, full);
    // An open map is a projection of this list. Repainting it here keeps a bot added or renamed in
    // the conversation visible in the map without waiting for the two-second data tick.
    if window.get_hub_open() {
        paint_hub(window, workspace);
    }
}

/// Parses a stored `#rrggbb` into a Slint colour, falling back to the hub blue.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn hub_colour(value: &str) -> slint::Color {
    let raw = value.trim().trim_start_matches('#');
    let encoded = u32::from_str_radix(raw, 16)
        .ok()
        .filter(|_| raw.len() == 6)
        .map_or(0xff3b6ea5, |rgb| 0xff00_0000 | rgb);
    slint::Color::from_argb_encoded(encoded)
}

/// Draws the hub view from the window's own data.
///
/// Nothing is read from the hub here: the bots come from the window's bot list, the commands from each
/// bot's in-memory transcript, and the machines from the list the network surface already filled. A
/// 2-second refresh while the view is open repaints those same sources, so a bot that answered in the
/// conversation is visible in its terminal without a second data path.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
/// The compact cost/context line for one bot node.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn hub_metric(node: &hub_view::NodeData) -> String {
    if node.kind != "bot" {
        return String::new();
    }
    let has_numbers = node.context_tokens > 0
        || node.cost_micros > 0
        || node.elapsed_seconds > 0
        || node.estimated
        || node.cost_hourly;
    if !has_numbers {
        return String::new();
    }
    let cost = if node.cost_micros == 0 && node.estimated {
        "unpriced".to_owned()
    } else {
        fmt_money(node.cost_micros)
    };
    let cost = if node.cost_hourly {
        format!("{cost}/h")
    } else {
        cost
    };
    let mut parts = Vec::new();
    if node.context_tokens > 0 {
        parts.push(format!("ctx {}", fmt_tokens(node.context_tokens)));
    }
    if node.cost_micros > 0 || node.estimated {
        parts.push(cost);
    }
    if node.elapsed_seconds > 0 {
        parts.push(fmt_elapsed(node.elapsed_seconds));
    }
    parts.join(" · ")
}

/// The machines on the map: this window's own machine, then the tailnet's.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn hub_client_data(machines: &[MachineRow], machine_line: &str) -> Vec<hub_view::NodeData> {
    // The local machine is always on the map: it is where this window runs, even when the tailnet
    // has not been asked for anything.
    let mut client_data = vec![hub_view::client_node(
        "machine-this",
        "This machine",
        if machine_line.is_empty() {
            "the window's own machine"
        } else {
            machine_line
        },
        "local",
        "machine",
    )];
    for machine in machines {
        let name = if machine.name.is_empty() {
            machine.fqdn.to_string()
        } else {
            machine.name.to_string()
        };
        client_data.push(hub_view::client_node(
            &format!("client-{}", machine.node),
            &name,
            &machine.detail,
            "reachable",
            "client",
        ));
    }
    client_data
}

#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn paint_hub(window: &AppWindow, workspace: &Arc<Mutex<Workspace>>) {
    let machines: Vec<MachineRow> = window.get_machines().iter().collect();
    let address = window.get_hub_loopback().to_string();
    let machine_line = window.get_machine_line().to_string();

    let state = workspace.lock().expect("the workspace lock");
    let dashboard = &state.hub.dashboard;
    let dots_at = state.hub.dots_at;
    let dots_revision = state.hub.dots_revision;
    let mode = state.hub.mode.clone();
    let motion = state.hub.motion;
    let camera = state.hub.camera;
    let mut selected = state.hub.selected.clone();
    let replay = dashboard.replay().is_some();
    let mut bots = Vec::new();
    let mut indices = Vec::new();
    // Chat holds only the current squad. The dashboard can inspect the whole hub.
    let roster = dashboard.roster.as_ref().unwrap_or(&state.bots);
    for (index, bot) in roster.iter().enumerate() {
        if dashboard.visible(bot) {
            bots.push(bot.clone());
            indices.push(index);
        }
    }
    let usage = if replay {
        None
    } else {
        state.hub_usage.clone()
    };
    let recent = if replay {
        Vec::new()
    } else {
        state.hub.recent.clone()
    };
    let selected_bot = state.selected;
    let label = dashboard.label();
    let cursor = dashboard.cursor;
    let count = dashboard.events.len();
    let focused = dashboard.follow;
    if focused
        && let Some(actor) = dashboard.active_actor()
        && let Some(index) = bots
            .iter()
            .position(|bot| !actor.is_empty() && (bot.name == actor || bot.id == actor))
    {
        selected = hub_view::bot_id(&bots[index], indices[index]);
    }
    let client_data = hub_client_data(&machines, &machine_line);
    let map = hub_view::layout(&mode, bots.len(), client_data.len());
    let mut data: Vec<(hub_view::NodeData, hub_view::Vec3)> =
        Vec::with_capacity(1 + bots.len() + client_data.len());
    data.push((
        hub_view::hub_node(&address, bots.len(), client_data.len()),
        map.hub,
    ));
    let now = aerie_core::now_unix();
    for (index, bot) in bots.iter().enumerate() {
        let key = conversation::key(
            &bot.name,
            state
                .current
                .get(&bot.name)
                .map(String::as_str)
                .filter(|id| !id.is_empty()),
        );
        let messages = if replay {
            None
        } else {
            state.histories.get(&key).map(Vec::as_slice)
        };
        let mut node = hub_view::bot_node(bot, indices[index], messages);
        node.bot_index = state
            .bots
            .iter()
            .position(|b| {
                if b.id.is_empty() {
                    b.name == bot.name
                } else {
                    b.id == bot.id
                }
            })
            .and_then(|i| i32::try_from(i).ok())
            .unwrap_or(-1);
        apply_hub_usage(&mut node, usage.as_ref(), bot, now);
        dashboard.decorate(&mut node, bot);
        data.push((node, map.bots.get(index).copied().unwrap_or_default()));
    }
    drop(state);
    window.set_hub_event_label(label.into());
    window.set_hub_event_count(i32::try_from(count).unwrap_or(i32::MAX));
    window.set_hub_cursor(i32::try_from(cursor).unwrap_or(0));
    for (index, client) in client_data.into_iter().enumerate() {
        data.push((client, map.clients.get(index).copied().unwrap_or_default()));
    }

    // Keep the selection across a rebuild. A bot selected in the conversation is the first choice;
    // after that the identifier is what survives a reorder.
    if !data.iter().any(|(node, _)| node.id == selected) {
        selected = hub_selection(&data, selected_bot);
    }

    let hub_projection = hub_view::project(map.hub, &camera);
    let mut built: Vec<(HubNode, f32)> = Vec::with_capacity(data.len());
    let mut edges: Vec<HubEdge> = Vec::with_capacity(data.len().saturating_sub(1));
    for (node, point) in &data {
        let projected = hub_view::project(*point, &camera);
        built.push(hub_node(node, projected, &mode, &selected, hub_projection));
        if let Some(edge) = hub_edge(node, projected, hub_projection, &selected) {
            edges.push(edge);
        }
    }

    // The map's dots are the recent messages, projected through the same camera as the nodes. Only
    // endpoints that resolve to a node are drawn; a message's body is never read here.
    let blocked = data
        .iter()
        .filter(|(n, _)| matches!(n.state.as_str(), "needs approval" | "blocked" | "failed"))
        .map(|(n, _)| n.name.as_str())
        .collect::<Vec<_>>();
    let (dots, dots_summary, dots_hold) =
        hub_dots(&recent, &bots, &map, &camera, dots_at, &blocked);

    // The model's order is the draw order: far first, near last, so a nearer card covers a farther
    // one in the orbit exactly as the depth says it should.
    built.sort_by(|left, right| {
        right
            .1
            .partial_cmp(&left.1)
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    let mut nodes: Vec<HubNode> = built.into_iter().map(|(node, _)| node).collect();
    hub_dashboard::arrange(window, &mut nodes);

    let selected_data = data
        .iter()
        .find(|(node, _)| node.id == selected)
        .map(|(node, _)| node.clone())
        .unwrap_or_default();

    {
        let mut state = workspace.lock().expect("the workspace lock");
        state.hub.selected = selected;
    }

    let dots_live = !dots.is_empty() && motion && dots_hold > 0;
    window.set_hub_nodes(slint::ModelRc::new(slint::VecModel::from(nodes)));
    window.set_hub_edges(slint::ModelRc::new(slint::VecModel::from(edges)));
    window.set_hub_dots(slint::ModelRc::new(slint::VecModel::from(dots)));
    window.set_hub_dots_live(dots_live);
    window.set_hub_dots_hold(dots_hold as f32);
    window.set_hub_dots_revision(i32::try_from(dots_revision).unwrap_or(0));
    window.set_hub_dots_summary(dots_summary.into());
    let selected_metric = hub_metric(&selected_data);
    let selected_metric_note = if selected_data.kind == "bot" && selected_data.estimated {
        "est".to_owned()
    } else {
        String::new()
    };
    let hour_summary = usage.as_ref().map_or_else(String::new, |usage| {
        let cost = manage_cost_text(
            usage.totals.cost_micros,
            usage.totals.unpriced_calls,
            usage.totals.calls,
        );
        let unpriced = manage_unpriced_note(usage.totals.unpriced_calls);
        format!(
            "{} calls · {} in / {} out · {}{} · {} running",
            usage.totals.calls,
            fmt_tokens(usage.totals.input_tokens),
            fmt_tokens(usage.totals.output_tokens),
            cost,
            if unpriced.is_empty() {
                String::new()
            } else {
                format!(" · {unpriced}")
            },
            usage.active.len()
        )
    });
    window.set_hub_selected_metric(selected_metric.into());
    window.set_hub_selected_metric_note(selected_metric_note.into());
    window.set_hub_hour_summary(hour_summary.into());
    window.set_hub_mode(mode.into());
    window.set_hub_motion(motion);
    window.set_hub_bot_count(i32::try_from(bots.len()).unwrap_or(0));
    window.set_hub_client_count(
        i32::try_from(
            data.iter()
                .filter(|(node, _)| node.kind == "machine" || node.kind == "client")
                .count(),
        )
        .unwrap_or(0),
    );
    window.set_hub_selected_name(selected_data.name.clone().into());
    window.set_hub_selected_role(selected_data.role.clone().into());
    window.set_hub_selected_state(selected_data.state.clone().into());
    window.set_hub_selected_kind(selected_data.kind.clone().into());
    window.set_hub_selected_detail(selected_data.detail.clone().into());
    window.set_hub_selected_model(selected_data.model.clone().into());
    window.set_hub_selected_command(selected_data.command.clone().into());
    window.set_hub_selected_command_detail(selected_data.command_detail.clone().into());
    window.set_hub_selected_previous(selected_data.previous.clone().into());
    window.set_hub_selected_previous_detail(selected_data.previous_detail.clone().into());
    window.set_hub_selected_has_command(selected_data.has_command);
    window.set_hub_selected_bot(selected_data.bot_index);
    window.set_hub_selected_calls(selected_data.calls);
    // The GL backdrop is drawn from the same projected nodes and edges the labels use, so a drag
    // asks for one frame and the labels never drift from the frame. Nothing is asked for while the
    // view is 2D or the frame is off.
    #[cfg(all(feature = "gl-orbit", target_os = "linux"))]
    {
        let worker = workspace.lock().expect("the workspace lock").gl.clone();
        if let Some(worker) = worker {
            gl_orbit::request(window, &worker);
        }
    }
}

/// Applies the manager's usage to one bot node: its hourly total, or its running calls.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn apply_hub_usage(
    node: &mut hub_view::NodeData,
    usage: Option<&hub::UsageOverview>,
    bot: &hub::BotInfo,
    now: i64,
) {
    let Some(usage) = usage else {
        return;
    };
    let hourly = usage.agents.iter().find(|g| g.key == bot.id);
    if let Some(group) = hourly {
        node.spend_arc = hub_dashboard::arc(group.totals.cost_micros, usage.totals.cost_micros);
    }
    let running: Vec<&hub::UsageActive> = usage
        .active
        .iter()
        .filter(|call| call.bot_id == bot.id)
        .collect();
    let run = if !running.is_empty() {
        "running"
    } else if bot.enabled {
        "idle"
    } else {
        "disabled"
    };
    node.state = hub_view::run_state(bot, run);
    if running.is_empty() {
        if let Some(group) = hourly {
            node.cost_micros = group.totals.cost_micros;
            node.cost_hourly = true;
            node.estimated = group.totals.unpriced_calls > 0;
        }
        return;
    }
    node.context_tokens = running
        .iter()
        .map(|call| call.input_tokens)
        .fold(0_i64, i64::saturating_add);
    node.input_arc = hub_dashboard::arc(
        node.context_tokens,
        usage
            .active
            .iter()
            .map(|a| a.input_tokens)
            .fold(0_i64, i64::saturating_add),
    );
    node.cost_micros = running
        .iter()
        .map(|call| call.cost_micros)
        .fold(0_i64, i64::saturating_add);
    node.estimated = running.iter().any(|call| call.estimated);
    node.elapsed_seconds = running
        .iter()
        .map(|call| now.saturating_sub(call.started_at).max(0))
        .max()
        .unwrap_or(0);
}

/// The selection a rebuilt map keeps: the bot, then its identifier, then any bot, then the hub.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn hub_selection(data: &[(hub_view::NodeData, hub_view::Vec3)], selected_bot: usize) -> String {
    if let Some((node, _)) = data
        .iter()
        .find(|(node, _)| usize::try_from(node.bot_index).ok() == Some(selected_bot))
    {
        return node.id.clone();
    }
    data.iter()
        .find(|(node, _)| node.kind == "bot")
        .map_or_else(|| "hub".to_owned(), |(node, _)| node.id.clone())
}

/// One drawn node: its place, size, colour, and the metric the card shows.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn hub_node(
    node: &hub_view::NodeData,
    projected: hub_view::Projection,
    mode: &str,
    selected: &str,
    _hub_projection: hub_view::Projection,
) -> (HubNode, f32) {
    let (depth_opacity, depth_size) = hub_view::depth_style(projected.depth);
    let (opacity, size) = if mode == "3d" {
        (depth_opacity, depth_size)
    } else {
        (1.0, 1.0)
    };
    let base = match node.kind.as_str() {
        "hub" => 0.105,
        "bot" => 0.075,
        _ => 0.038,
    };
    let selected_now = node.id == selected;
    let accent = hub_node_accent(node);
    (
        HubNode {
            id: node.id.clone().into(),
            name: node.name.clone().into(),
            role: node.role.clone().into(),
            state: node.state.clone().into(),
            kind: node.kind.clone().into(),
            accent,
            nx: projected.nx,
            ny: projected.ny,
            input_arc: node.input_arc.clone().into(),
            spend_arc: node.spend_arc.clone().into(),
            show_label: true,
            show_detail: true,
            radius: base * projected.scale * size,
            opacity,
            selected: selected_now,
            bot_index: node.bot_index,
            command: node.command.clone().into(),
            command_detail: node.command_detail.clone().into(),
            previous: node.previous.clone().into(),
            previous_detail: node.previous_detail.clone().into(),
            has_command: node.has_command,
            detail: node.detail.clone().into(),
            model: node.model.clone().into(),
            calls: node.calls,
            metric: if node.kind == "bot" {
                hub_metric(node)
            } else {
                String::new()
            }
            .into(),
            metric_note: if node.kind == "bot" && node.estimated {
                "est".to_owned()
            } else {
                String::new()
            }
            .into(),
            icon: if node.kind == "bot" {
                icon::bot(&node.color)
            } else {
                slint::Image::default()
            },
        },
        projected.depth,
    )
}

/// The colour a node is drawn in.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn hub_node_accent(node: &hub_view::NodeData) -> slint::Color {
    if node.kind == "bot" {
        hub_colour(&icon::colour_of(&node.color))
    } else {
        hub_colour(&node.color)
    }
}

/// The line from the hub to one node, or nothing for the hub itself.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn hub_edge(
    node: &hub_view::NodeData,
    projected: hub_view::Projection,
    hub: hub_view::Projection,
    selected: &str,
) -> Option<HubEdge> {
    if node.kind == "hub" {
        return None;
    }
    let selected_now = node.id == selected;
    Some(HubEdge {
        commands: format!(
            "M {:.2} {:.2} L {:.2} {:.2}",
            (hub.nx + 1.0) * 1000.0,
            (hub.ny + 1.0) * 1000.0,
            (projected.nx + 1.0) * 1000.0,
            (projected.ny + 1.0) * 1000.0,
        )
        .into(),
        accent: hub_node_accent(node),
        opacity: if selected_now {
            0.55
        } else if node.kind == "bot" {
            0.26
        } else {
            0.16
        },
        selected: selected_now,
    })
}

/// The recent-message dots, their status line, and how long the frame loop must keep running.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn hub_dots(
    recent: &[hub::MessageInfo],
    bots: &[hub::BotInfo],
    map: &hub_view::Layout,
    camera: &hub_view::Camera,
    now: i64,
    blocked: &[&str],
) -> (Vec<HubDot>, String, i64) {
    let recent_dots = hub_view::dots(recent, bots, map, now);
    let dots_hold = recent_dots
        .iter()
        .map(|dot| dot.created_at.saturating_add(3) - now)
        .max()
        .unwrap_or(0)
        .clamp(0, hub_view::DOT_SECONDS);
    let dots_summary = if recent_dots.is_empty() {
        String::new()
    } else {
        let newest = recent_dots
            .iter()
            .max_by_key(|dot| dot.created_at)
            .map(|dot| dot.label.clone())
            .unwrap_or_default();
        let noun = if recent_dots.len() == 1 {
            "message"
        } else {
            "messages"
        };
        format!(
            "{} {noun} in the last {} s · newest {newest}",
            recent_dots.len(),
            hub_view::DOT_SECONDS
        )
    };
    let dots: Vec<HubDot> = recent_dots
        .iter()
        .map(|dot| {
            let from = hub_view::project(dot.from_point, camera);
            let to = hub_view::project(dot.to_point, camera);
            let stopped = bots.iter().enumerate().any(|(index, bot)| {
                blocked.contains(&bot.name.as_str()) && hub_view::bot_id(bot, index) == dot.to
            });
            HubDot {
                stopped: dot.blocked || stopped,
                age: now
                    .saturating_sub(dot.created_at)
                    .clamp(0, hub_view::DOT_SECONDS) as f32,
                trail: hub_dashboard::trail(from, to).into(),
                from_x: from.nx,
                from_y: from.ny,
                to_x: to.nx,
                to_y: to.ny,
                accent: hub_colour(&dot.color),
                label: dot.label.clone().into(),
            }
        })
        .collect();
    (dots, dots_summary, dots_hold)
}

/// Paints the permissions control: always visible, and saying which mode is in force.
///
/// A person has to be able to see that the assistant is answering its own requests, at the moment they
/// are typing, or the mode is a thing that happened to them (ADR 0044).
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn paint_permissions(window: &AppWindow, full: bool) {
    window.set_permissions_full(full);
    window.set_permissions_label(
        if full {
            "Auto-approve tools"
        } else {
            "Ask before tools"
        }
        .into(),
    );
}

/// Draws the schedules the right column lists, for the selected bot first.
///
/// A schedule belongs to a bot, and the column is organised by bot: the selected bot's work comes
/// first because that is what a person is looking at (ADR 0044's assistant acts on its own schedule).
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn paint_schedules(window: &AppWindow, schedules: &[hub::ScheduleInfo], selected_bot: &str) {
    let mut ordered: Vec<&hub::ScheduleInfo> = schedules
        .iter()
        .filter(|schedule| schedule.bot == selected_bot)
        .collect();
    ordered.extend(
        schedules
            .iter()
            .filter(|schedule| schedule.bot != selected_bot),
    );
    let rows: Vec<ScheduleRow> = ordered
        .iter()
        .map(|schedule| ScheduleRow {
            name: schedule.name.clone().into(),
            when: schedule.when.clone().into(),
            active: schedule.active(),
        })
        .collect();
    window.set_schedule_rows(slint::ModelRc::new(slint::VecModel::from(rows)));
}

/// Draws the squad's board: its tasks by state, with the owner and the evidence.
///
/// The order is the board's own — open, assigned, active, blocked, done, cancelled — because that is
/// what a person scans for, and a task's own title is not an order. A state the store has that this
/// build does not know sorts last rather than vanishing.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn paint_board(window: &AppWindow, board: &hub::BoardInfo) {
    let order = |state: &str| {
        ["open", "assigned", "active", "blocked", "done", "cancelled"]
            .iter()
            .position(|known| *known == state)
            .unwrap_or(usize::MAX)
    };
    let mut tasks: Vec<&hub::BoardTaskInfo> = board.tasks.iter().collect();
    tasks.sort_by_key(|task| order(&task.state));
    let rows: Vec<BoardRow> = tasks
        .into_iter()
        .map(|task| BoardRow {
            id: task.id.clone().into(),
            title: task.title.clone().into(),
            state: task.state.clone().into(),
            owner: task.owner.clone().into(),
            evidence: task.evidence.clone().into(),
            kind: {
                let mut kind = if task.task_type.is_empty() {
                    String::new()
                } else if task.type_title.is_empty() {
                    task.task_type.clone()
                } else {
                    task.type_title.clone()
                };
                if !task.required_role.is_empty() {
                    if !kind.is_empty() {
                        kind.push_str(" · ");
                    }
                    kind.push_str("needs ");
                    kind.push_str(&task.required_role);
                }
                kind.into()
            },
        })
        .collect();
    window.set_board_on(board.on);
    window.set_board_rows(slint::ModelRc::new(slint::VecModel::from(rows)));
    window.set_board_message(board.message.clone().into());
}

/// Draws a task's timeline.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn paint_handoffs(window: &AppWindow, board: &hub::HandoffBoard) {
    let rows: Vec<TimelineRow> = board
        .timeline
        .iter()
        .map(|event| TimelineRow {
            when: event.at.to_string().into(),
            kind: event.kind.clone().into(),
            detail: event.detail.clone().into(),
        })
        .collect();
    window.set_handoff_events(slint::ModelRc::new(slint::VecModel::from(rows)));
    window.set_handoff_message(slint::SharedString::default());
}

/// Wires the board's history button and the handoff form.
#[allow(unused_variables)]
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn wire_board_handoffs(
    window: &AppWindow,
    slot: &Arc<Mutex<Embedded>>,
    workspace: &Arc<Mutex<Workspace>>,
) {
    // The empty board's one action. A title is all the form asks for; the board's own rules decide
    // the rest, and the returned board is painted rather than guessed from the title.
    window.on_board_add({
        let weak = window.as_weak();
        let slot = Arc::clone(slot);
        let workspace = Arc::clone(workspace);
        move |title| {
            let address = slot.lock().expect("the address lock").address.clone();
            if address.is_empty() {
                return;
            }
            let squad = {
                let state = workspace.lock().expect("the workspace lock");
                state.squad.id.clone()
            };
            let Some(window) = weak.upgrade() else {
                return;
            };
            match block_on(hub::add_board_task(&address, &squad, title.as_str())) {
                Ok(board) => {
                    paint_board(&window, &board);
                    window.set_board_new_task(slint::SharedString::default());
                }
                Err(error) => window.set_board_message(error.message().into()),
            }
        }
    });
    window.on_board_timeline({
        let weak = window.as_weak();
        let slot = Arc::clone(slot);
        move |task| {
            let address = slot.lock().expect("the address lock").address.clone();
            if address.is_empty() {
                return;
            }
            let Some(window) = weak.upgrade() else {
                return;
            };
            match block_on(hub::handoffs(&address, task.as_str())) {
                Ok(board) => paint_handoffs(&window, &board),
                Err(error) => window.set_handoff_message(error.message().into()),
            }
        }
    });
    window.on_board_handoff({
        let weak = window.as_weak();
        let slot = Arc::clone(slot);
        let workspace = Arc::clone(workspace);
        move |task, from, to, scope, next, transcript, files, commands, questions, blockers| {
            let address = slot.lock().expect("the address lock").address.clone();
            if address.is_empty() {
                return;
            }
            let Some(window) = weak.upgrade() else {
                return;
            };
            match block_on(hub::record_handoff(
                &address,
                task.as_str(),
                from.as_str(),
                to.as_str(),
                scope.as_str(),
                next.as_str(),
                transcript.as_str(),
                files.as_str(),
                commands.as_str(),
                questions.as_str(),
                blockers.as_str(),
            )) {
                Ok(board) => {
                    paint_handoffs(&window, &board);
                    // The owner moved, so the board is read again rather than guessed at.
                    load_board(&window, &slot, &workspace);
                    window.set_handoff_message(
                        "Recorded. The task moved to the receiving bot.".into(),
                    );
                }
                Err(error) => window.set_handoff_message(error.message().into()),
            }
        }
    });
}

/// Reads the board and paints it.
///
/// The board is the **selected squad's**: the squad picker names it in `?squad=`, and the hub refuses
/// a board whose squad does not exist rather than drawing another squad's work under this one's name.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn load_board(window: &AppWindow, slot: &Arc<Mutex<Embedded>>, workspace: &Arc<Mutex<Workspace>>) {
    let address = slot.lock().expect("the address lock").address.clone();
    if address.is_empty() {
        return;
    }
    let squad = {
        let state = workspace.lock().expect("the workspace lock");
        state.squad.id.clone()
    };
    match block_on(hub::board(&address, &squad)) {
        Ok(board) => paint_board(window, &board),
        // A hub that cannot be asked is a line on the surface, not a silent empty board.
        Err(error) => window.set_board_message(error.message().into()),
    }
}

/// Draws the squad's shared workspace: the files, the selected file, its diff, and its history.
///
/// The versions are drawn newest first, and the diff is the one the version recorded — the window
/// derives nothing, so a version with no stored diff cannot appear to have one.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn paint_shared_workspace(window: &AppWindow, shared: &hub::WorkspaceInfo) {
    let files: Vec<WorkspaceFile> = shared
        .files
        .iter()
        .map(|file| WorkspaceFile {
            path: file.path.clone().into(),
            version: format!("v{}", file.version).into(),
            author: file.author.clone().into(),
            when: file.when.clone().into(),
        })
        .collect();
    let versions: Vec<WorkspaceVersionRow> = shared
        .versions
        .iter()
        .map(|version| WorkspaceVersionRow {
            version: version.version.to_string().into(),
            author: version.author.clone().into(),
            when: version.when.clone().into(),
            diff: version.diff.clone().into(),
        })
        .collect();
    window.set_shared_on(shared.on);
    window.set_shared_files(slint::ModelRc::new(slint::VecModel::from(files)));
    window.set_shared_path(shared.path.clone().into());
    window.set_shared_version(
        if shared.version > 0 {
            format!("version {}", shared.version)
        } else {
            "not written yet".to_owned()
        }
        .into(),
    );
    window.set_shared_content(shared.content.clone().into());
    window.set_shared_diff(shared.diff.clone().into());
    window.set_shared_versions(slint::ModelRc::new(slint::VecModel::from(versions)));
    window.set_shared_message(shared.message.clone().into());
}

/// Reads the selected squad's shared workspace and paints it.
///
/// The **selected squad's**, like the board: the squad picker names it in `?squad=`, and the file
/// and version are the window's own choice, kept so a redraw asks for the same one.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn load_shared_workspace(
    window: &AppWindow,
    slot: &Arc<Mutex<Embedded>>,
    workspace: &Arc<Mutex<Workspace>>,
) {
    let address = slot.lock().expect("the address lock").address.clone();
    if address.is_empty() {
        return;
    }
    let (squad, path, version) = {
        let state = workspace.lock().expect("the workspace lock");
        (
            state.squad.id.clone(),
            state.shared_path.clone(),
            state.shared_version,
        )
    };
    match block_on(hub::shared_workspace(&address, &squad, &path, version)) {
        Ok(shared) => {
            {
                let mut state = workspace.lock().expect("the workspace lock");
                state.shared = shared.clone();
            }
            paint_shared_workspace(window, &shared);
        }
        // A hub that cannot be asked is a line on the surface, not a silently empty workspace.
        Err(error) => window.set_shared_message(error.message().into()),
    }
}

/// Connects the workspace panel to the hub's `/shared-workspace` route.
///
/// Selecting a file forgets the version, because a version number belongs to a file and the same
/// number is a different text in another one. Selecting a version keeps the file and reads that
/// version's text and diff, which is the history view §7.15 asks for.
///
/// A Slint binding has no headless test here: the store and the route are proved by their own tests,
/// and this function is the window's wiring — it is compiled, not exercised.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn wire_shared_workspace(
    window: &AppWindow,
    slot: &Arc<Mutex<Embedded>>,
    workspace: &Arc<Mutex<Workspace>>,
) {
    window.on_shared_chosen({
        let weak = window.as_weak();
        let slot = Arc::clone(slot);
        let workspace = Arc::clone(workspace);
        move |path| {
            {
                let mut state = workspace.lock().expect("the workspace lock");
                state.shared_path = path.to_string();
                state.shared_version = 0;
            }
            let Some(window) = weak.upgrade() else {
                return;
            };
            load_shared_workspace(&window, &slot, &workspace);
        }
    });

    window.on_shared_version_chosen({
        let weak = window.as_weak();
        let slot = Arc::clone(slot);
        let workspace = Arc::clone(workspace);
        move |index| {
            let Ok(index) = usize::try_from(index) else {
                return;
            };
            let chosen = {
                let state = workspace.lock().expect("the workspace lock");
                state
                    .shared
                    .versions
                    .get(index)
                    .map(|version| version.version)
            };
            let Some(chosen) = chosen else {
                return;
            };
            {
                let mut state = workspace.lock().expect("the workspace lock");
                state.shared_version = chosen;
            }
            let Some(window) = weak.upgrade() else {
                return;
            };
            load_shared_workspace(&window, &slot, &workspace);
        }
    });
}

/// Reads the schedules and paints them.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn load_schedules(
    window: &AppWindow,
    slot: &Arc<Mutex<Embedded>>,
    workspace: &Arc<Mutex<Workspace>>,
) {
    let address = slot.lock().expect("the address lock").address.clone();
    if address.is_empty() {
        return;
    }
    let selected = {
        let state = workspace.lock().expect("the workspace lock");
        state
            .bots
            .get(state.selected)
            .map(|bot| bot.name.clone())
            .unwrap_or_default()
    };
    match block_on(hub::schedules(&address)) {
        Ok(list) => paint_schedules(window, &list, &selected),
        // A hub that cannot be asked is a line on the surface, not a silent empty list.
        Err(error) => window.set_schedules_message(error.message().into()),
    }
}

/// Draws the routines the panel lists, for the selected bot first.
///
/// The row says what the routine may do and what it last cost, because those are the two facts a
/// person checks before leaving it switched on. A routine the profile hides arrives as no rows plus
/// the hub's sentence, which is drawn rather than an empty box.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn paint_routines(
    window: &AppWindow,
    routines: &[hub::RoutineInfo],
    message: &str,
    workspace: &Arc<Mutex<Workspace>>,
) {
    let selected = {
        let state = workspace.lock().expect("the workspace lock");
        state
            .bots
            .get(state.selected)
            .map(|bot| bot.name.clone())
            .unwrap_or_default()
    };
    let mut ordered: Vec<&hub::RoutineInfo> = routines
        .iter()
        .filter(|routine| routine.bot == selected)
        .collect();
    ordered.extend(routines.iter().filter(|routine| routine.bot != selected));
    let rows: Vec<RoutineRow> = ordered
        .iter()
        .map(|routine| RoutineRow {
            name: routine.name.clone().into(),
            when: routine.when.clone().into(),
            detail: format!(
                "{} · {} · per run{}{}",
                routine.when,
                if routine.read_only {
                    "read-only"
                } else {
                    "declared write"
                },
                routine.budget_micros,
                if routine.last_state.is_empty() {
                    String::new()
                } else if routine.last_state == "done" {
                    format!(
                        " · last run {} tokens, {} ·",
                        routine.last_tokens, routine.last_cost_micros
                    )
                } else {
                    format!(" · last run {}", routine.last_state)
                }
            )
            .into(),
            active: routine.active(),
        })
        .collect();
    window.set_routine_rows(slint::ModelRc::new(slint::VecModel::from(rows)));
    window.set_routines_message(message.into());
    {
        let mut state = workspace.lock().expect("the workspace lock");
        state.routines = routines.to_vec();
    }
}

/// Reads the routines and paints them.
///
/// The read happens whether or not the profile's toggle is on: the hub is what decides whether to
/// answer rows or a sentence saying the profile hides them, so the window cannot disagree with the
/// profile it just painted.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn load_routines(
    window: &AppWindow,
    slot: &Arc<Mutex<Embedded>>,
    workspace: &Arc<Mutex<Workspace>>,
) {
    let address = slot.lock().expect("the address lock").address.clone();
    if address.is_empty() {
        return;
    }
    match block_on(hub::routines(&address)) {
        Ok((rows, message)) => paint_routines(window, &rows, &message, workspace),
        Err(error) => window.set_routines_message(error.message().into()),
    }
}

/// Connects the Messages tab's thread picker to the window's own read.
///
/// Choosing a thread only changes what is drawn: the mailbox was already read, so this is not a
/// second data path and it writes nothing to the hub.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn wire_threads(
    window: &AppWindow,
    slot: &Arc<Mutex<Embedded>>,
    workspace: &Arc<Mutex<Workspace>>,
) {
    window.on_message_thread_chosen({
        let weak = window.as_weak();
        let slot = Arc::clone(slot);
        let workspace = Arc::clone(workspace);
        move |id| {
            let Some(window) = weak.upgrade() else {
                return;
            };
            let next = id.to_string();
            {
                let mut state = workspace.lock().expect("the workspace lock");
                if state.mailbox_thread != next {
                    state.mailbox_expanded_thread.clear();
                }
                state.mailbox_thread = next.clone();
            }
            let address = slot.lock().expect("the address lock").address.clone();
            if !address.is_empty() {
                load_thread_history(&address, &workspace, &next);
            }
            paint_messages(&window, &workspace);
            mark_active_thread_read(&window, &slot, &workspace);
        }
    });
    window.on_message_thread_toggle({
        let weak = window.as_weak();
        let workspace = Arc::clone(workspace);
        move || {
            let Some(window) = weak.upgrade() else {
                return;
            };
            {
                let mut state = workspace.lock().expect("the workspace lock");
                state.mailbox_expanded = !state.mailbox_expanded;
            }
            paint_messages(&window, &workspace);
        }
    });
    window.on_message_open_bot({
        let weak = window.as_weak();
        let workspace = Arc::clone(workspace);
        move |bot| {
            let Some(window) = weak.upgrade() else {
                return;
            };
            let index = {
                let state = workspace.lock().expect("the workspace lock");
                state
                    .bots
                    .iter()
                    .position(|candidate| candidate.name == bot.as_str())
            };
            if let Some(index) = index {
                // Selecting the bot through the existing callback reloads its conversation,
                // restoring its newest stored conversation when it has one and leaving a fresh
                // empty transcript for a new conversation when it does not.
                window.invoke_bot_chosen(i32::try_from(index).unwrap_or(0));
            }
        }
    });
    window.on_message_reply_send({
        let weak = window.as_weak();
        let slot = Arc::clone(slot);
        let workspace = Arc::clone(workspace);
        move |body| {
            send_reply(
                weak.clone(),
                Arc::clone(&slot),
                Arc::clone(&workspace),
                body.to_string(),
            );
        }
    });
    window.on_message_reply_retry({
        let weak = window.as_weak();
        let slot = Arc::clone(slot);
        let workspace = Arc::clone(workspace);
        move || {
            let Some(window) = weak.upgrade() else {
                return;
            };
            send_reply(
                weak.clone(),
                Arc::clone(&slot),
                Arc::clone(&workspace),
                window.get_message_reply().to_string(),
            );
        }
    });
}

/// Sends one human reply into the selected bot's thread, retrying once before offering Retry.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn send_reply(
    weak: slint::Weak<AppWindow>,
    slot: Arc<Mutex<Embedded>>,
    workspace: Arc<Mutex<Workspace>>,
    body: String,
) {
    let Some(window) = weak.upgrade() else {
        return;
    };
    let body = body.trim().to_owned();
    if body.is_empty() {
        return;
    }
    let to = window.get_messages_for().to_string();
    if to.is_empty() {
        return;
    }
    let thread = {
        let state = workspace.lock().expect("the workspace lock");
        state.mailbox_thread.clone()
    };
    let address = slot.lock().expect("the address lock").address.clone();
    if address.is_empty() {
        window.set_messages_message("the hub is not ready yet".into());
        return;
    }
    window.set_message_reply_pending(true);
    window.set_message_reply_failed(false);
    window.set_messages_message(slint::SharedString::default());
    std::thread::spawn(move || {
        // One automatic retry covers a hub that was restarting between the click and the write; a
        // second failure keeps the text and leaves the Retry button in charge.
        let outcome = block_on(hub::send_message(&address, &to, &body, &thread))
            .or_else(|_| block_on(hub::send_message(&address, &to, &body, &thread)));
        let _ = slint::invoke_from_event_loop(move || {
            let Some(window) = weak.upgrade() else {
                return;
            };
            window.set_message_reply_pending(false);
            match outcome {
                Ok(message) => {
                    {
                        let mut state = workspace.lock().expect("the workspace lock");
                        state.mailbox.push(message);
                    }
                    window.set_message_reply("".into());
                    window.set_message_reply_failed(false);
                    paint_messages(&window, &workspace);
                }
                Err(error) => {
                    window.set_message_reply_failed(true);
                    window.set_messages_message(
                        format!("reply not sent: {}", error.message()).into(),
                    );
                }
            }
        });
    });
}

/// The bot participant of a mailbox thread that the conversation column can open.
///
/// The selected bot wins when it is in the thread; otherwise the first participant that is one of
/// the window's bots. Empty means no participant is a bot the window can select, so no link is
/// drawn rather than a link to a name the window does not know.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn thread_bot(participants: &[String], bots: &[String], selected: &str) -> String {
    let is_bot = |name: &str| bots.iter().any(|bot| bot == name);
    if !selected.is_empty() && is_bot(selected) && participants.iter().any(|name| name == selected)
    {
        return selected.to_owned();
    }
    participants
        .iter()
        .find(|name| is_bot(name))
        .cloned()
        .unwrap_or_default()
}

/// The read-only review line for one mailbox thread, counting only rows that exist.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn thread_review_line(group: &thread::Thread) -> String {
    let count = group.messages.len();
    let noun = if count == 1 { "message" } else { "messages" };
    let handoffs = group
        .messages
        .iter()
        .filter(|message| message.kind == "handoff")
        .count();
    let decisions = group
        .messages
        .iter()
        .filter(|message| thread::needs_decision(message))
        .count();
    let mut line = format!("Full history · {count} {noun}");
    if handoffs > 0 {
        let word = if handoffs == 1 { "handoff" } else { "handoffs" };
        line.push_str(&format!(" · {handoffs} {word}"));
    }
    if decisions > 0 {
        let phrase = if decisions == 1 {
            "1 needs decision".to_owned()
        } else {
            format!("{decisions} need decision")
        };
        line.push_str(&format!(" · {phrase}"));
    }
    line
}

/// Replaces one thread's rows in the window's mailbox with its complete history from the hub.
///
/// The hub's thread read returns every stored message, oldest first, including rows older than the
/// recent-traffic window. Other threads in the local mailbox stay as they were.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn merge_thread_history(
    mailbox: &mut Vec<hub::MessageInfo>,
    thread_id: &str,
    history: Vec<hub::MessageInfo>,
) {
    mailbox.retain(|message| message.thread_id != thread_id);
    mailbox.extend(history);
}

/// Reads one thread's complete history and merges it into the mailbox on screen.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn load_thread_history(address: &str, workspace: &Arc<Mutex<Workspace>>, thread_id: &str) {
    if address.is_empty() || thread_id.trim().is_empty() {
        return;
    }
    if let Ok(history) = block_on(hub::message_thread(address, thread_id)) {
        let mut state = workspace.lock().expect("the workspace lock");
        merge_thread_history(&mut state.mailbox, thread_id, history);
    }
}

/// Draws the messages the selected bot is part of.
///
/// A thread is the mailbox grouped by `thread_id`, newest conversation first. Inside a thread the
/// messages read forwards, and each bubble carries the sender, recipient, kind, origin, delivery
/// state, routing supervisor, and time as words. A handoff is a capsule between the two ends; an
/// escalation carries the word `decision` rather than only a colour. Bot-to-bot traffic is shown in
/// full; the history read returns every stored message, not only the recent window.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn paint_messages(window: &AppWindow, workspace: &Arc<Mutex<Workspace>>) {
    let (messages, selected_bot, chosen, bot_names, roles, was_expanded, expanded_thread) = {
        let state = workspace.lock().expect("the workspace lock");
        let selected = state
            .bots
            .get(state.selected)
            .map(|bot| bot.name.clone())
            .unwrap_or_default();
        let names: Vec<String> = state.bots.iter().map(|bot| bot.name.clone()).collect();
        let roles: Vec<(String, String)> = state
            .bots
            .iter()
            .map(|bot| (bot.name.clone(), role_for_bot(&state, &bot.name)))
            .collect();
        (
            state.mailbox.clone(),
            selected,
            state.mailbox_thread.clone(),
            names,
            roles,
            state.mailbox_expanded,
            state.mailbox_expanded_thread.clone(),
        )
    };
    let now = aerie_core::now_unix();
    let groups: Vec<thread::Thread> = thread::groups(&messages)
        .into_iter()
        .filter(|group| {
            selected_bot.is_empty() || group.participants.iter().any(|name| name == &selected_bot)
        })
        .collect();
    let active = if groups.iter().any(|group| group.id == chosen) {
        chosen
    } else {
        groups
            .first()
            .map(|group| group.id.clone())
            .unwrap_or_default()
    };
    let active_group = groups.iter().find(|group| group.id == active);
    let thread_long = active_group.is_some_and(thread::Thread::is_long);
    let thread_summary = active_group
        .map(thread::Thread::summary_line)
        .unwrap_or_default();
    let thread_expanded = if thread_long {
        if expanded_thread == active {
            was_expanded
        } else {
            false
        }
    } else {
        true
    };
    let rows: Vec<MessageRow> = active_group
        .map(|group| {
            let newest = group.messages.len().saturating_sub(1);
            group
                .messages
                .iter()
                .enumerate()
                .map(|(index, message)| MessageRow {
                    thread: message.thread_id.clone().into(),
                    from: message.from.clone().into(),
                    role: roles
                        .iter()
                        .find(|(name, _)| name == &message.from)
                        .map(|(_, role)| role.clone())
                        .unwrap_or_default()
                        .into(),
                    to: if message.to == aerie_store::mailbox::HUMAN {
                        "you".to_owned()
                    } else {
                        message.to.clone()
                    }
                    .into(),
                    // The body is drawn whole and wrapped: a thread is for reading, not skimming.
                    body: message.body.clone().into(),
                    kind: message.kind.clone().into(),
                    origin: message.origin.clone().into(),
                    time: thread::age(message.created_at, now).into(),
                    side: thread::side(message).as_str().into(),
                    handoff: message.kind == "handoff",
                    decision: thread::needs_decision(message),
                    urgent: message.is_urgent(),
                    via: message.via.clone().into(),
                    state: message.state().into(),
                    newest: index == newest,
                })
                .collect()
        })
        .unwrap_or_default();
    let thread_review = active_group.map(thread_review_line).unwrap_or_default();
    let threads: Vec<MessageThread> = groups
        .iter()
        .map(|group| MessageThread {
            id: group.id.clone().into(),
            title: group.title().into(),
            detail: group.detail(now).into(),
            active: group.id == active,
            bot: thread_bot(&group.participants, &bot_names, &selected_bot).into(),
            decisions: i32::try_from(
                group
                    .messages
                    .iter()
                    .filter(|message| thread::needs_decision(message))
                    .count(),
            )
            .unwrap_or(0),
        })
        .collect();
    {
        let mut state = workspace.lock().expect("the workspace lock");
        state.mailbox_thread = active.clone();
        state.mailbox_expanded = thread_expanded;
        state.mailbox_expanded_thread = active;
    }
    let all_messages: Vec<&hub::MessageInfo> = groups
        .iter()
        .flat_map(|group| group.messages.iter())
        .collect();
    let total = all_messages.len();
    let decisions = all_messages
        .iter()
        .filter(|message| thread::needs_decision(message))
        .count();
    let unread = all_messages
        .iter()
        .filter(|message| message.is_unread_for_person())
        .count();
    let undelivered = all_messages
        .iter()
        .filter(|message| message.is_undelivered_for(&selected_bot))
        .count();
    let attention = all_messages
        .iter()
        .filter(|message| {
            thread::needs_decision(message)
                || message.is_unread_for_person()
                || message.is_undelivered_for(&selected_bot)
        })
        .count();
    window.set_message_threads(slint::ModelRc::new(slint::VecModel::from(threads)));
    window.set_message_rows(slint::ModelRc::new(slint::VecModel::from(rows)));
    window.set_message_thread_long(thread_long);
    window.set_message_thread_expanded(thread_expanded);
    window.set_message_thread_summary(thread_summary.into());
    window.set_message_thread_review(thread_review.into());
    window.set_message_count(i32::try_from(total).unwrap_or(0));
    window.set_message_decisions(i32::try_from(decisions).unwrap_or(0));
    window.set_message_unread(i32::try_from(unread).unwrap_or(0));
    window.set_message_undelivered(i32::try_from(undelivered).unwrap_or(0));
    window.set_message_attention(i32::try_from(attention).unwrap_or(0));
    window.set_messages_for(selected_bot.clone().into());
    window.set_message_reply_to(selected_bot.into());
    window.set_messages_message(slint::SharedString::default());
}

/// Marks the person's rows in the active mailbox thread read, when there are any waiting.
///
/// The route updates the hub's delivery/read timestamps; this only updates the local copy after the
/// hub accepts it, so the badge never claims a state the store did not record. A hub that refuses
/// leaves the badge alone and says so in the Messages panel.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn mark_active_thread_read(
    window: &AppWindow,
    slot: &Arc<Mutex<Embedded>>,
    workspace: &Arc<Mutex<Workspace>>,
) {
    let address = slot.lock().expect("the address lock").address.clone();
    if address.is_empty() {
        return;
    }
    let (bot, thread, needs) = {
        let state = workspace.lock().expect("the workspace lock");
        let bot = state
            .bots
            .get(state.selected)
            .map(|bot| bot.name.clone())
            .unwrap_or_default();
        let thread = state.mailbox_thread.clone();
        let needs = !thread.is_empty()
            && state
                .mailbox
                .iter()
                .any(|message| message.thread_id == thread && message.is_unread_for_person());
        (bot, thread, needs)
    };
    if !needs {
        return;
    }
    match block_on(hub::mark_thread_read(&address, &thread, &bot)) {
        Ok(_) => {
            let now = aerie_core::now_unix();
            {
                let mut state = workspace.lock().expect("the workspace lock");
                for message in &mut state.mailbox {
                    if message.thread_id == thread && message.is_unread_for_person() {
                        if message.delivered_at == 0 {
                            message.delivered_at = now;
                        }
                        message.read_at = now;
                    }
                }
            }
            paint_messages(window, workspace);
        }
        Err(error) => window.set_messages_message(
            format!("could not mark thread read: {}", error.message()).into(),
        ),
    }
}

/// Reads the complete thread histories and paints the Messages tab.
///
/// The read spans every mailbox at the window's loopback peer, then keeps the threads the selected
/// bot is in. That is what makes a two-bot exchange read in both directions and transparent: a
/// message the selected bot sent is not in its own mailbox, but it is in the stored thread, and the
/// history read includes every stored message rather than only the recent-traffic window.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn load_messages(
    window: &AppWindow,
    slot: &Arc<Mutex<Embedded>>,
    workspace: &Arc<Mutex<Workspace>>,
) {
    let address = slot.lock().expect("the address lock").address.clone();
    if address.is_empty() {
        return;
    }
    let selected = {
        let state = workspace.lock().expect("the workspace lock");
        state
            .bots
            .get(state.selected)
            .map(|bot| bot.name.clone())
            .unwrap_or_default()
    };
    match block_on(hub::message_threads(&address, 1000)) {
        Ok(list) => {
            let relevant: Vec<hub::MessageInfo> = list
                .into_iter()
                .filter(|message| {
                    selected.is_empty() || message.from == selected || message.to == selected
                })
                .collect();
            {
                let mut state = workspace.lock().expect("the workspace lock");
                state.mailbox = relevant;
            }
            paint_messages(window, workspace);
            // Opening the Messages view shows the active thread, so its human rows become read.
            mark_active_thread_read(window, slot, workspace);
            // A transcript link depends on the loaded mailbox rows, so draw it once they are here.
            paint_chat(window, workspace);
        }
        // A hub that cannot be asked says so, rather than drawing an empty mailbox that looks like
        // one nobody has written to.
        Err(error) => window.set_messages_message(error.message().into()),
    }
}

/// One subtask tree row: its labels, its summaries, and its spend, in the order they read.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn subtask_row(task: &hub::SubtaskInfo) -> SubtaskRow {
    let provider = if task.provider.is_empty() {
        "no provider"
    } else {
        task.provider.as_str()
    };
    let model = if task.model.is_empty() {
        "no model"
    } else {
        task.model.as_str()
    };
    let mut detail = String::new();
    push_summary(&mut detail, &task.input_summary, " → ");
    push_summary(&mut detail, &task.answer_summary, " → ");
    push_summary(&mut detail, &task.result, " → ");
    let mut terms = Vec::new();
    if task.tokens > 0 {
        terms.push(format!("{} tokens", task.tokens));
    }
    if task.cost_micros > 0 {
        terms.push(usd(task.cost_micros));
    }
    if !terms.is_empty() {
        push_summary(&mut detail, &terms.join(" · "), " · ");
    }
    SubtaskRow {
        title: format!("{} · {} · {provider}/{model}", task.kind, task.state).into(),
        detail: detail.into(),
        depth: task.depth,
    }
}

/// Appends one part to a row's detail, with the separator only when a part is already there.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn push_summary(detail: &mut String, part: &str, separator: &str) {
    if part.is_empty() {
        return;
    }
    if !detail.is_empty() {
        detail.push_str(separator);
    }
    detail.push_str(part);
}

/// Draws a conversation's subtask tree, with each node indented by its depth.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn paint_subtasks(window: &AppWindow, tasks: &[hub::SubtaskInfo]) {
    let rows: Vec<SubtaskRow> = tasks.iter().map(subtask_row).collect();
    window.set_subtask_rows(slint::ModelRc::new(slint::VecModel::from(rows)));
}

/// Reads the selected conversation's subtask tree. A conversation with no stored row has no tree
/// yet, and a read that fails says so rather than drawing an empty tree that looks like no work.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn load_subtasks(
    window: &AppWindow,
    slot: &Arc<Mutex<Embedded>>,
    workspace: &Arc<Mutex<Workspace>>,
) {
    let address = slot.lock().expect("the address lock").address.clone();
    let conversation = {
        let state = workspace.lock().expect("the workspace lock");
        let bot = conversation_name(&state);
        state.current.get(&bot).filter(|id| !id.is_empty()).cloned()
    };
    let Some(conversation) = conversation else {
        window.set_subtask_rows(slint::ModelRc::new(slint::VecModel::from(
            Vec::<SubtaskRow>::new(),
        )));
        window.set_subtask_message(slint::SharedString::default());
        return;
    };
    if address.is_empty() {
        return;
    }
    match block_on(hub::subtasks(&address, &conversation)) {
        Ok(tasks) => {
            paint_subtasks(window, &tasks);
            window.set_subtask_message(slint::SharedString::default());
        }
        Err(error) => window.set_subtask_message(error.message().into()),
    }
}

/// Reads what belongs to the selected bot: its vault, the files it works from, and the models it may
/// be asked for.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn refresh_selected(
    window: &AppWindow,
    slot: &Arc<Mutex<Embedded>>,
    workspace: &Arc<Mutex<Workspace>>,
) {
    let address = slot.lock().expect("the address lock").address.clone();
    if address.is_empty() {
        return;
    }
    let bot = {
        let state = workspace.lock().expect("the workspace lock");
        state.bots.get(state.selected).cloned()
    };
    // The models a bot may be asked for are every model the installation stores, plus the bot's own
    // when it names one the providers do not (which the hub will refuse with a sentence rather than
    // silently swapping it).
    match block_on(hub::models(&address)) {
        Ok(models) => {
            let mut offered = vec![AUTO_LABEL.to_owned()];
            offered.extend(models);
            if let Some(bot) = &bot
                && !bot.model.is_empty()
                && !offered.iter().any(|model| model == &bot.model)
            {
                offered.push(bot.model.clone());
            }
            // What each model costs and what the router picked. A read that fails leaves the picker
            // with plain names rather than with an empty list, because naming a model is still
            // possible when its price is not known.
            let selected = bot
                .as_ref()
                .map(|bot| bot.model.clone())
                .filter(|model| !model.is_empty())
                .unwrap_or_default();
            let fit = block_on(hub::model_fit(&address, &selected, "")).ok();
            let labels: Vec<slint::SharedString> = offered
                .iter()
                .map(|name| model_label(name, fit.as_ref()).into())
                .collect();
            let chosen = workspace
                .lock()
                .expect("workspace")
                .composer
                .model_override
                .clone();
            let index = chosen
                .as_ref()
                .or_else(|| bot.as_ref().map(|b| &b.model))
                .and_then(|name| offered.iter().position(|model| model == name))
                .unwrap_or(0);
            let model_ready =
                offered.len() > 1 || fit.as_ref().is_some_and(|fit| fit.chosen.is_some());
            {
                let mut state = workspace.lock().expect("the workspace lock");
                state.models = offered;
                state.fit = fit;
            }
            window.set_chat_models(slint::ModelRc::new(slint::VecModel::from(labels)));
            window.set_chat_model(i32::try_from(index).unwrap_or(0));
            window.set_chat_model_ready(model_ready);
            paint_fit(window, workspace);
        }
        Err(error) => {
            window.set_chat_model_ready(false);
            window.set_chat_file_message(error.message().into());
        }
    }

    match block_on(hub::vault(
        &address,
        bot.as_ref().map_or("", |bot| bot.name.as_str()),
    )) {
        Ok(entries) => {
            let rows: Vec<PanelRow> = entries
                .iter()
                .map(|entry| PanelRow {
                    title: entry.name.clone().into(),
                    detail: {
                        let vault = match entry.scope.as_str() {
                            "bot" => "this bot's vault",
                            "team" => "team vault",
                            _ => "the installation's vault",
                        };
                        if entry.description.is_empty() {
                            vault.to_owned()
                        } else {
                            format!("{} · {}", vault, entry.description)
                        }
                    }
                    .into(),
                })
                .collect();
            window.set_secrets_rows(slint::ModelRc::new(slint::VecModel::from(rows)));
            window.set_secrets_message(slint::SharedString::default());
        }
        Err(error) => window.set_secrets_message(error.message().into()),
    }
    // The Messages tab is about this bot, so switching bots reads its threads too. The history list
    // follows the bot, and on a fresh window the newest conversation is restored into the
    // transcript. Both are reads: nothing here changes the store.
    load_messages(window, slot, workspace);
    refresh_conversations(window, &address, workspace);
    load_subtasks(window, slot, workspace);
}

/// Attaches the files a person chose, saying which one could not be read.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn add_files(window: &AppWindow, workspace: &Arc<Mutex<Workspace>>, paths: &[std::path::PathBuf]) {
    let mut refused = Vec::new();
    {
        let mut state = workspace.lock().expect("the workspace lock");
        for path in paths {
            if state.files.len() >= attach::MAX_ATTACHMENTS {
                refused.push(format!(
                    "a message carries at most {} files",
                    attach::MAX_ATTACHMENTS
                ));
                break;
            }
            match attach::read_attachment(path) {
                Ok(file) => state.files.push(file),
                Err(error) => refused.push(error.message().to_owned()),
            }
        }
    }
    paint_files(window, workspace);
    window.set_chat_file_message(if refused.is_empty() {
        slint::SharedString::default()
    } else {
        refused.join("; ").into()
    });
}

/// A readable file size for the composer's attachment chips.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn format_bytes(bytes: usize) -> String {
    if bytes < 1024 {
        return format!("{bytes} B");
    }
    let kb = bytes as f64 / 1024.0;
    if kb < 1024.0 {
        return format!("{kb:.1} KB");
    }
    format!("{:.1} MB", kb / 1024.0)
}

/// Draws the chips of the files the composer carries.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn paint_files(window: &AppWindow, workspace: &Arc<Mutex<Workspace>>) {
    render_files(window, &workspace.lock().expect("workspace"));
}

#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn render_files(window: &AppWindow, state: &Workspace) {
    let rows: Vec<AttachedFile> = state
        .files
        .iter()
        .map(|file| AttachedFile {
            name: file.name.clone().into(),
            detail: format_bytes(file.bytes()).into(),
            preview: file.text.chars().take(600).collect::<String>().into(),
            is_image: file.png.is_some(),
            thumbnail: attach::thumbnail(file),
        })
        .collect();
    window.set_chat_files(slint::ModelRc::new(slint::VecModel::from(rows)));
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
        .spawn(move || watch_loop(&slot))
        .ok();
}

/// The watcher's loop: the first pass is the baseline, and every pass after it says what changed.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn watch_loop(slot: &Arc<Mutex<Embedded>>) {
    let mut seen: Option<watch::Snapshot> = None;
    // The rows a `desktop` channel delivered are announced once each and then forgotten by this
    // set, not by the hub: the hub keeps them for a day so a window that starts late still shows
    // them (ADR 0034).
    let mut announced: std::collections::HashSet<String> = std::collections::HashSet::new();
    loop {
        // The first snapshot is the baseline and the one that matters most: a request that arrives
        // before it is taken would never be announced. So the watcher waits only a moment until the
        // hub has answered once, and a minute after that.
        std::thread::sleep(watch_interval(seen.is_some()));
        let address = slot.lock().expect("the address lock").address.clone();
        if address.is_empty() {
            continue;
        }
        let Some(next) = watch_read(&address, &mut announced) else {
            continue;
        };
        if let Some(previous) = &seen {
            for notice in watch::notices(previous, &next) {
                notify::send(&notice.summary, &notice.body);
            }
        }
        seen = Some(next);
    }
}

/// One pass over the hub: the delivered rows are announced, and the snapshot is the new baseline.
///
/// A refused read is not news and not an error worth a message: the hub may be restarting, and the
/// next pass will say whether anything changed.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn watch_read(
    address: &str,
    announced: &mut std::collections::HashSet<String>,
) -> Option<watch::Snapshot> {
    let (Ok(status), Ok(secrets), Ok(approvals)) = block_on(async {
        (
            hub::window_view(address, "status").await,
            hub::window_view(address, "secrets").await,
            hub::window_view(address, "approvals").await,
        )
    }) else {
        return None;
    };
    if let Ok(delivered) = block_on(hub::window_view(address, "notifications")) {
        announce(&delivered, announced);
    }
    Some(watch::snapshot(&status, &secrets, &approvals))
}

/// Announces each delivered row once, remembering the ones already said.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn announce(delivered: &serde_json::Value, announced: &mut std::collections::HashSet<String>) {
    for (id, title, body) in watch::delivered(delivered) {
        if announced.insert(id) {
            notify::send(&title, &body);
        }
    }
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
#[cfg(not(any(target_os = "android", target_os = "ios")))]
const fn watch_interval(seen: bool) -> std::time::Duration {
    if seen {
        WATCH_INTERVAL
    } else {
        WATCH_FIRST_INTERVAL
    }
}

/// The wait before the watcher has its baseline.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
const WATCH_FIRST_INTERVAL: std::time::Duration = std::time::Duration::from_secs(2);

/// The wait between polls once it has one.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
const WATCH_INTERVAL: std::time::Duration = std::time::Duration::from_secs(60);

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
/// Draws the packs: what ships that is not installed, and what is installed with its next action.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn paint_packs(window: &AppWindow, packs: &hub::Packs) {
    let built_in: Vec<PackRow> = packs
        .built_in
        .iter()
        .map(|pack| PackRow {
            id: pack.id.clone().into(),
            title: pack.name.clone().into(),
            detail: if pack.installed {
                format!("{} · installed; see the list below", pack.version)
            } else {
                format!("{} · not installed", pack.version)
            }
            .into(),
            primary: if pack.installed {
                String::new()
            } else {
                "install".to_owned()
            }
            .into(),
            primary_label: if pack.installed {
                String::new()
            } else {
                "Install".to_owned()
            }
            .into(),
        })
        .collect();
    let installed: Vec<PackRow> = packs
        .packs
        .iter()
        .map(|pack| {
            let (primary, label) = if pack.state == "proposed" {
                ("approve", "Approve")
            } else if pack.enabled {
                ("disable", "Disable")
            } else {
                ("enable", "Enable")
            };
            PackRow {
                id: pack.id.clone().into(),
                title: pack.name.clone().into(),
                detail: format!(
                    "{} · {} · {}",
                    pack.version,
                    pack.state,
                    if pack.enabled { "enabled" } else { "off" }
                )
                .into(),
                primary: primary.into(),
                primary_label: label.into(),
            }
        })
        .collect();
    window.set_pack_built_in(slint::ModelRc::new(slint::VecModel::from(built_in)));
    window.set_pack_installed(slint::ModelRc::new(slint::VecModel::from(installed)));
}

/// One preset as a readable card: local loopback choices say they need no internet or key.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn provider_preset_row(name: &str, base_url: &str, needs_key: bool) -> ProviderPresetRow {
    let local = aerie_store::routing::is_loopback(base_url);
    let detail = if base_url.is_empty() {
        "Your own endpoint. A loopback URL runs locally with no internet and no key.".to_owned()
    } else if local {
        format!("Local · {base_url} · no internet and no key needed")
    } else if needs_key {
        format!("{base_url} · needs an API key")
    } else {
        format!("{base_url} · no key needed")
    };
    ProviderPresetRow {
        name: name.into(),
        detail: detail.into(),
        base_url: base_url.into(),
        needs_key,
    }
}

/// Puts local loopback presets first, remote presets next, and the empty Custom card last.
///
/// The installation is local-first and often air-gapped: a person opening Models should see the
/// endpoints that need no internet before the hosted ones, not have to scroll past them.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn local_presets_first(mut rows: Vec<ProviderPresetRow>) -> Vec<ProviderPresetRow> {
    let rank = |row: &ProviderPresetRow| {
        if row.base_url.is_empty() {
            2
        } else if aerie_store::routing::is_loopback(row.base_url.as_str()) {
            0
        } else {
            1
        }
    };
    rows.sort_by_key(rank);
    rows
}

/// The store's own presets, in card order for the wizard and Settings.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn store_preset_rows() -> Vec<ProviderPresetRow> {
    local_presets_first(
        aerie_store::providers::PRESETS
            .iter()
            .map(|preset| provider_preset_row(preset.name, preset.base_url, preset.needs_key))
            .collect(),
    )
}

/// The hub's presets, in card order for the Settings provider card.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn hub_preset_rows(presets: &[hub::ProviderPreset]) -> Vec<ProviderPresetRow> {
    local_presets_first(
        presets
            .iter()
            .map(|preset| provider_preset_row(&preset.name, &preset.base_url, preset.needs_key))
            .collect(),
    )
}

/// One model's price in words, never inventing a zero for an unpriced model.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn model_price_text(
    input: Option<i64>,
    output: Option<i64>,
    free: bool,
    discount: i64,
    local: bool,
) -> String {
    if free {
        return "free".to_owned();
    }
    match (input, output) {
        (Some(input), Some(output)) => {
            let mut parts = vec![
                format!("{} in", per_million(input)),
                format!("{} out", per_million(output)),
            ];
            if discount > 0 {
                parts.push(format!("{discount}% off"));
            }
            parts.join(" · ")
        }
        _ if local => "local · no API cost".to_owned(),
        _ => "price not published".to_owned(),
    }
}

/// The discovered chat models as selectable rows with their prices.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn discovered_model_rows(
    discovered: &hub::DiscoveredModels,
    base_url: &str,
    selected: &str,
) -> Vec<ProviderModelRow> {
    let local = aerie_store::routing::is_loopback(base_url);
    let selected = selected.trim();
    discovered
        .models
        .iter()
        .map(|name| {
            let detail = discovered.details.iter().find(|detail| detail.id == *name);
            let price = detail.map_or_else(
                || model_price_text(None, None, false, 0, local),
                |detail| {
                    model_price_text(
                        detail.input_micros_per_million,
                        detail.output_micros_per_million,
                        detail.free,
                        detail.discount_percent,
                        local,
                    )
                },
            );
            let detail = match detail {
                Some(detail) if !detail.capabilities.is_empty() => {
                    format!("{price} · {}", detail.capabilities.join(", "))
                }
                _ => price,
            };
            ProviderModelRow {
                name: name.clone().into(),
                detail: detail.into(),
                selected: selected == name.as_str(),
            }
        })
        .collect()
}

/// The saved provider's models as rows, using the stored prices when discovery has seen them.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn saved_model_rows(provider: &hub::ProviderInfo) -> Vec<ProviderModelRow> {
    let local = aerie_store::routing::is_loopback(&provider.base_url);
    provider
        .models
        .iter()
        .map(|model| {
            let price = provider.prices.iter().find(|price| price.model == *model);
            let detail = price.map_or_else(
                || model_price_text(None, None, false, 0, local),
                |price| {
                    model_price_text(
                        Some(price.input_micros_per_million),
                        Some(price.output_micros_per_million),
                        price.free,
                        price.discount_percent,
                        local,
                    )
                },
            );
            ProviderModelRow {
                name: model.clone().into(),
                detail: detail.into(),
                selected: provider.models.len() == 1,
            }
        })
        .collect()
}

/// The Settings search index: each group's fields, searched as real text.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
const SETTINGS_SEARCH_FIELDS: [(&str, usize, &str, &str); 31] = [
    (
        "Models",
        0,
        "Provider connection",
        "Preset, provider name, base URL, API key, save and reload",
    ),
    (
        "Models",
        0,
        "Fetch models and prices",
        "See discovered chat models and their prices",
    ),
    (
        "Models",
        0,
        "Advanced provider settings",
        "Raw model list, reasoning dialect, extra headers, enabled",
    ),
    (
        "Models",
        0,
        "Key pool",
        "Manage provider keys, caps, and rate limits",
    ),
    (
        "Models",
        0,
        "Model roles",
        "Planner, worker, and utility provider/model choices",
    ),
    (
        "Work",
        1,
        "How you work",
        "Profile and the surfaces the window draws",
    ),
    (
        "Work",
        1,
        "Surfaces",
        "Squads, board, routines, workspace, lab, and integrations",
    ),
    (
        "Work",
        1,
        "Window",
        "Reduce motion and remembered view preferences",
    ),
    (
        "Work",
        1,
        "Memory",
        "Facts, preferences, procedures, decisions, and lessons",
    ),
    (
        "Work",
        1,
        "Deferred queue",
        "Paid work window and promoted light work",
    ),
    (
        "Work",
        1,
        "Connectors",
        "Allowed host, deny list, and assignment",
    ),
    (
        "Work",
        1,
        "Domain packs",
        "Install, approve, enable, and disable packs",
    ),
    (
        "Work",
        1,
        "Glossary",
        "Plain-language meanings for the words this window uses",
    ),
    (
        "Teams",
        2,
        "Tailscale network",
        "OAuth client, tailnet DNS, join code, and machines",
    ),
    (
        "Teams",
        2,
        "Your teams",
        "Create a team, members, invitations, and node sharing",
    ),
    (
        "Teams",
        2,
        "Roles and bindings",
        "Bind a team role to a member and revoke it",
    ),
    (
        "Teams",
        2,
        "Provider grants",
        "Share provider access with a team or member",
    ),
    ("Teams", 2, "Access requests", "Answer a request for access"),
    (
        "Teams",
        2,
        "Reviews",
        "Assignments waiting for this account",
    ),
    (
        "Teams",
        2,
        "Peer requests",
        "Ask a peer for a provider token",
    ),
    ("Teams", 2, "Audit export", "Export the team audit file"),
    (
        "Security",
        3,
        "Security checklist",
        "Checklist, fleet facts, and standing grants",
    ),
    (
        "Security",
        3,
        "Standing grants",
        "Revoke a grant that outlives one call",
    ),
    (
        "Security",
        3,
        "A bot's budget",
        "Daily tokens and monthly cost caps",
    ),
    (
        "Security",
        3,
        "Projects and tools",
        "Narrow a bot's projects and tools",
    ),
    (
        "Security",
        3,
        "A squad's pool",
        "Shared squad token and cost ceiling",
    ),
    (
        "Advanced",
        4,
        "Management",
        "Manager dashboard and live broadcast, both off by default",
    ),
    (
        "Advanced",
        4,
        "Manager dashboard",
        "Enable the read-only management view",
    ),
    (
        "Advanced",
        4,
        "Live broadcast",
        "Share the hub screen with a TV and rotate the token",
    ),
    (
        "Advanced",
        4,
        "Installation",
        "Installation name, hub address, and master key",
    ),
    (
        "Advanced",
        4,
        "Rename",
        "Change the name this hub answers to",
    ),
];

/// Filters the Settings groups and fields by a real substring query.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn settings_search(query: &str) -> Vec<SettingsSearchResult> {
    let query = query.trim().to_lowercase();
    if query.is_empty() {
        return Vec::new();
    }
    let mut results: Vec<SettingsSearchResult> = Vec::new();
    for (group, section, title, detail) in SETTINGS_SEARCH_FIELDS {
        let haystack = format!("{group} {title} {detail}").to_lowercase();
        if haystack.contains(&query) {
            results.push(SettingsSearchResult {
                section: i32::try_from(section).unwrap_or(0),
                title: format!("{group} · {title}").into(),
                detail: detail.into(),
            });
        }
    }
    // Goal-group labels and notes are searchable too, so a broad word like "security" returns the
    // group even when no field label repeats it.
    for (index, label) in ["Models", "Work", "Teams", "Security", "Advanced"]
        .iter()
        .enumerate()
    {
        if label.to_lowercase().contains(&query)
            && !results
                .iter()
                .any(|result| result.section == i32::try_from(index).unwrap_or(0))
        {
            results.push(SettingsSearchResult {
                section: i32::try_from(index).unwrap_or(0),
                title: (*label).to_owned().into(),
                detail: "Open this Settings group".into(),
            });
        }
    }
    results
}

/// Draws the three model roles into their fields, as `provider/model` or empty.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn paint_roles(window: &AppWindow, roles: &[hub::RoleInfo]) {
    let value = |role: &str| -> String {
        roles
            .iter()
            .find(|row| row.role == role)
            .and_then(|row| {
                let provider = row.provider.as_deref().filter(|value| !value.is_empty())?;
                let model = row.model.as_deref().filter(|value| !value.is_empty())?;
                Some(format!("{provider}/{model}"))
            })
            .unwrap_or_default()
    };
    let planner = value("planner");
    let worker = value("worker");
    let utility = value("utility");
    window.set_settings_planner(planner.clone().into());
    window.set_settings_worker(worker.clone().into());
    window.set_settings_utility(utility.clone().into());
    // The baseline is what the hub holds, so a typed edit is visibly unsaved until Save roles
    // succeeds.
    window.set_settings_planner_baseline(planner.into());
    window.set_settings_worker_baseline(worker.into());
    window.set_settings_utility_baseline(utility.into());
}

/// Parses a dollar amount from a settings field into millionths.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn parse_micros(text: &str) -> Option<i64> {
    let text = text.trim().trim_start_matches('$').replace(',', "");
    if text.is_empty() {
        return Some(0);
    }
    let dollars: f64 = text.parse().ok()?;
    if !dollars.is_finite() || dollars < 0.0 {
        return None;
    }
    Some((dollars * 1_000_000.0).round() as i64)
}

/// Parses a token cap; blank is zero.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn parse_tokens(text: &str) -> Option<i64> {
    let text = text.trim().replace(',', "");
    if text.is_empty() {
        return Some(0);
    }
    text.parse::<i64>().ok().filter(|tokens| *tokens >= 0)
}

/// Paints one provider's key pool.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn paint_keys(window: &AppWindow, keys: &hub::ProviderKeys) {
    let now = aerie_core::now_unix();
    let rows: Vec<KeyRow> = keys.keys.iter().map(|key| key_row(key, now)).collect();
    window.set_key_rows(slint::ModelRc::new(slint::VecModel::from(rows)));
    window.set_key_pool_provider_key_in_use(keys.provider_key_in_use);
    window.set_key_pool_provider(keys.provider.clone().into());
    window.set_key_pool_provider_url(window.get_settings_base_url());
    window.set_key_pool_summary(key_summary(&keys.keys).into());
    window.set_key_remove_pending(slint::SharedString::default());
    window.set_key_pool_message(slint::SharedString::default());
}

/// Draws one key's state, caps, usage, and today's model split.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn key_row(key: &hub::ProviderKey, now: i64) -> KeyRow {
    let status = match key.status.as_str() {
        "disabled" => "Disabled",
        "quarantined" => "Quarantined",
        "daily_cap" => "Daily cap",
        "monthly_cap" => "Monthly cap",
        _ => "Healthy",
    };
    let today = if key.tokens_per_day > 0 {
        format!(
            "{} / {} tokens",
            fmt_tokens(key.today.tokens),
            fmt_tokens(key.tokens_per_day)
        )
    } else {
        format!("{} tokens", fmt_tokens(key.today.tokens))
    };
    let month = if key.micros_per_month > 0 {
        format!(
            "{} / {}",
            fmt_money(key.month_cost_micros),
            fmt_money(key.micros_per_month)
        )
    } else {
        fmt_money(key.month_cost_micros)
    };
    let models: Vec<KeyModel> = key
        .models
        .iter()
        .map(|model| KeyModel {
            model: model.model.clone().into(),
            calls: i32::try_from(model.calls).unwrap_or(i32::MAX),
            tokens: i32::try_from(model.input_tokens.saturating_add(model.output_tokens))
                .unwrap_or(i32::MAX),
            cost: if model.cost_micros > 0 {
                fmt_money(model.cost_micros)
            } else {
                "cost not reported".to_owned()
            }
            .into(),
        })
        .collect();
    KeyRow {
        id: key.id.clone().into(),
        label: key.label.clone().into(),
        status: status.into(),
        detail: key.last_error.clone().unwrap_or_default().into(),
        today: today.into(),
        month: month.into(),
        last: key
            .last_used_at
            .map(|used| format!("{} ago", fmt_elapsed(now.saturating_sub(used))))
            .unwrap_or_else(|| "never".to_owned())
            .into(),
        rate: if key.requests_per_minute > 0 {
            format!("{}/min", key.requests_per_minute)
        } else {
            "no rate".to_owned()
        }
        .into(),
        rate_value: i32::try_from(key.requests_per_minute).unwrap_or(i32::MAX),
        tokens_cap: i32::try_from(key.tokens_per_day).unwrap_or(i32::MAX),
        micros_cap: (key.micros_per_month as f32) / 1_000_000.0,
        quarantine_ends: key
            .quarantined_until
            .filter(|until| *until > now)
            .map(|until| fmt_elapsed(until.saturating_sub(now)))
            .unwrap_or_default()
            .into(),
        models: slint::ModelRc::new(slint::VecModel::from(models)),
        next: key.next,
        enabled: key.enabled,
        quarantined: key.status == "quarantined",
    }
}

/// The one line a person reads without opening the drawer: counts and the next key.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn key_summary(keys: &[hub::ProviderKey]) -> String {
    if keys.is_empty() {
        return String::new();
    }
    let count = |status: &str| keys.iter().filter(|key| key.status == status).count();
    let mut parts = vec![format!(
        "{} key{}",
        keys.len(),
        if keys.len() == 1 { "" } else { "s" }
    )];
    parts.push(format!("{} healthy", count("healthy")));
    let quarantined = count("quarantined");
    if quarantined > 0 {
        parts.push(format!("{quarantined} quarantined"));
    }
    let at_cap = count("daily_cap") + count("monthly_cap");
    if at_cap > 0 {
        parts.push(format!("{at_cap} at cap"));
    }
    let disabled = count("disabled");
    if disabled > 0 {
        parts.push(format!("{disabled} disabled"));
    }
    if let Some(next) = keys.iter().find(|key| key.next) {
        parts.push(format!("Next: {}", next.label));
    }
    parts.join(" · ")
}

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
                "{} · {} · {} · {} · {}",
                if provider.active {
                    "in use"
                } else if provider.enabled {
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
                if provider.headers.is_empty() {
                    "no extra headers".to_owned()
                } else {
                    format!("headers: {}", provider.headers.join(", "))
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
    *cache.lock().expect("the provider cache") = providers.clone();
    window.set_provider_rows(slint::ModelRc::new(slint::VecModel::from(rows)));
    // A window that opened afresh fills the form with the provider this installation answers with,
    // because an empty form beside a saved list reads as settings that were lost. The key is never
    // read back, so that field stays empty and the sentence says why.
    if let Some(active) = providers.iter().find(|provider| provider.active) {
        fill_provider_form(window, active);
    }
}

/// Puts one provider in the Settings form, and says what is known about its key.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn fill_provider_form(window: &AppWindow, provider: &hub::ProviderInfo) {
    let name = provider.name.clone();
    let reasoning = if provider.reasoning.is_empty() {
        "openai".to_owned()
    } else {
        provider.reasoning.clone()
    };
    let base_url = provider.base_url.clone();
    let models = provider.models.join(", ");
    window.set_settings_name(name.clone().into());
    window.set_settings_reasoning(reasoning.clone().into());
    window.set_settings_base_url(base_url.clone().into());
    window.set_settings_models(models.clone().into());
    window.set_settings_enabled(provider.enabled);
    // The key is never read back, so a field that kept the old value would be a value the surface
    // does not have. Empty is "keep the stored one", which is the only honest thing this surface can
    // say about a credential it cannot see.
    window.set_settings_api_key("".into());
    // The header values are sealed too, so the field starts empty; empty keeps what is stored.
    window.set_settings_headers("".into());
    // The saved provider's chat models and stored prices travel with the form, so opening Settings
    // shows what was fetched rather than an empty list beside a configured row.
    let rows = saved_model_rows(provider);
    window.set_settings_discovered_models(slint::ModelRc::new(slint::VecModel::from(rows)));
    // The baseline is the form Rust just wrote: edits are measured against this, not against an
    // assumed value.
    window.set_settings_name_baseline(name.into());
    window.set_settings_reasoning_baseline(reasoning.into());
    window.set_settings_base_url_baseline(base_url.into());
    window.set_settings_models_baseline(models.into());
    window.set_settings_api_key_baseline("".into());
    window.set_settings_headers_baseline("".into());
    window.set_settings_enabled_baseline(provider.enabled);
    window.set_settings_message(
        if provider.has_key {
            "In use. A key is stored: leave the field empty to keep it, or type a new one."
        } else if aerie_store::routing::is_loopback(&provider.base_url) {
            "In use as a local loopback provider: no internet and no key are required."
        } else {
            "In use, with no key stored for it."
        }
        .into(),
    );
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
    wire_settings_provider_chosen(window, slot, providers);
    wire_settings_settings_preset(window);
    wire_settings_search(window);
    wire_settings_provider_save(window, slot, providers);
    wire_settings_roles_save(window, slot, providers);
    wire_settings_pack_action(window, slot, providers);
    wire_settings_settings_discover(window, slot, providers);
    wire_settings_key_pool_refresh(window, slot, providers);
    wire_settings_key_pool_add(window, slot, providers);
    wire_settings_key_pool_details(window, slot, providers);
    wire_settings_key_pool_caps(window, slot, providers);
    wire_settings_key_pool_rate(window, slot, providers);
    wire_settings_key_pool_pause(window, slot, providers);
    wire_settings_key_pool_action(window, slot, providers);
    wire_settings_settings_refresh(window, slot, providers);
}

#[allow(unused_variables)]
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn wire_settings_provider_chosen(
    window: &AppWindow,
    slot: &Arc<Mutex<Embedded>>,
    providers: &Arc<Mutex<Vec<hub::ProviderInfo>>>,
) {
    window.on_provider_chosen({
        let weak = window.as_weak();
        let cache = Arc::clone(providers);
        let slot = Arc::clone(slot);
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
            fill_provider_form(&window, &provider);
            let address = slot.lock().expect("the address lock").address.clone();
            let weak = weak.clone();
            let provider_name = provider.name.clone();
            std::thread::spawn(move || {
                let outcome = block_on(hub::provider_keys(&address, &provider_name));
                let _ = slint::invoke_from_event_loop(move || {
                    if let Some(window) = weak.upgrade() {
                        match outcome {
                            Ok(keys) => paint_keys(&window, &keys),
                            Err(error) => window.set_key_pool_message(error.message().into()),
                        }
                    }
                });
            });
        }
    });
}

/// Fills the provider card from one preset; writes nothing, like the wizard's preset cards.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn wire_settings_settings_preset(window: &AppWindow) {
    window.on_settings_preset({
        let weak = window.as_weak();
        move |name| {
            let Some(window) = weak.upgrade() else {
                return;
            };
            let Some(preset) = aerie_store::providers::preset(name.as_str()) else {
                return;
            };
            window.set_settings_name(preset.name.into());
            window.set_settings_base_url(preset.base_url.into());
            window.set_settings_reasoning(preset.reasoning.as_str().into());
            window.set_settings_models(slint::SharedString::default());
            window.set_settings_discovered_models(slint::ModelRc::new(slint::VecModel::from(
                Vec::<ProviderModelRow>::new(),
            )));
            if !preset.needs_key {
                window.set_settings_api_key(slint::SharedString::default());
            }
            window.set_settings_message(
                if aerie_store::routing::is_loopback(preset.base_url) {
                    format!(
                        "{} selected: local loopback, no internet and no key needed. Fetch models when ready.",
                        preset.name
                    )
                } else {
                    format!("{} selected. Paste the API key, then Fetch models.", preset.name)
                }
                .into(),
            );
        }
    });
}

/// Filters the Settings groups and fields as a person types.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn wire_settings_search(window: &AppWindow) {
    window.on_settings_search_changed({
        let weak = window.as_weak();
        move |query| {
            let Some(window) = weak.upgrade() else {
                return;
            };
            let results = settings_search(query.as_str());
            window.set_settings_search_results(slint::ModelRc::new(slint::VecModel::from(results)));
        }
    });
}

#[allow(unused_variables)]
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn wire_settings_provider_save(
    window: &AppWindow,
    slot: &Arc<Mutex<Embedded>>,
    providers: &Arc<Mutex<Vec<hub::ProviderInfo>>>,
) {
    window.on_provider_save({
        let weak = window.as_weak();
        let slot = Arc::clone(slot);
        let cache = Arc::clone(providers);
        move |name, reasoning, base_url, models, api_key, enabled, headers| {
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
                    reasoning.as_str(),
                    base_url.as_str(),
                    models.as_str(),
                    api_key.as_str(),
                    enabled,
                    headers.as_str(),
                ));
                if outcome.is_ok() {
                    // Store the endpoint's published prices and capabilities after the save,
                    // without delaying the settings answer. A refused discovery leaves the saved
                    // provider intact. The rows are then drawn on the window too, so a first-time
                    // provider keeps the models and prices Fetch models or the save discovered.
                    let address = address.clone();
                    let name = name.to_string();
                    let base_url = base_url.to_string();
                    let weak_after = weak.clone();
                    std::thread::spawn(move || {
                        let Ok(discovered) =
                            block_on(hub::discover_catalog(&address, &name, &base_url, ""))
                        else {
                            return;
                        };
                        let endpoint = base_url.clone();
                        let joined = discovered.models.join(", ");
                        let rows = discovered_model_rows(&discovered, &endpoint, &joined);
                        let _ = slint::invoke_from_event_loop(move || {
                            let Some(window) = weak_after.upgrade() else {
                                return;
                            };
                            if window.get_settings_name().as_str() != name.as_str() {
                                return;
                            }
                            window.set_settings_discovered_models(slint::ModelRc::new(
                                slint::VecModel::from(rows),
                            ));
                            if !joined.is_empty() {
                                window.set_settings_models(joined.into());
                            }
                        });
                    });
                }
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
                            window.set_settings_headers("".into());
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
}

#[allow(unused_variables)]
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn wire_settings_roles_save(
    window: &AppWindow,
    slot: &Arc<Mutex<Embedded>>,
    providers: &Arc<Mutex<Vec<hub::ProviderInfo>>>,
) {
    window.on_roles_save({
        let weak = window.as_weak();
        let slot = Arc::clone(slot);
        move |planner, worker, utility| {
            let address = slot.lock().expect("the address lock").address.clone();
            if address.is_empty() {
                return;
            }
            save_roles(
                weak.clone(),
                address,
                planner.to_string(),
                worker.to_string(),
                utility.to_string(),
            );
        }
    });
}

/// Writes the three model roles, or reports the first one that is not `provider/model`.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn save_roles(
    weak: slint::Weak<AppWindow>,
    address: String,
    planner: String,
    worker: String,
    utility: String,
) {
    let baseline = (planner.clone(), worker.clone(), utility.clone());
    std::thread::spawn(move || {
        let entries = [
            ("planner", planner),
            ("worker", worker),
            ("utility", utility),
        ];
        let mut failure: Option<String> = None;
        for (role, value) in entries {
            let value = value.trim();
            // Empty is the router's choice, which is a clear; a value without the separator is a
            // typo, not a request to clear.
            let (provider, model) = if value.is_empty() {
                ("", "")
            } else if let Some((provider, model)) = value.split_once('/') {
                (provider.trim(), model.trim())
            } else {
                failure = Some(format!(
                    "{role} is written provider/model, for example local/small"
                ));
                break;
            };
            if let Err(error) = block_on(hub::set_role(&address, role, provider, model)) {
                failure = Some(error.message().to_owned());
                break;
            }
        }
        let _ = slint::invoke_from_event_loop(move || {
            let Some(window) = weak.upgrade() else {
                return;
            };
            match failure {
                Some(message) => window.set_roles_message(message.into()),
                None => {
                    window.set_settings_planner_baseline(baseline.0.into());
                    window.set_settings_worker_baseline(baseline.1.into());
                    window.set_settings_utility_baseline(baseline.2.into());
                    window.set_roles_message(
                        "Saved. Empty means the router decides that role.".into(),
                    );
                }
            }
        });
    });
}

#[allow(unused_variables)]
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn wire_settings_pack_action(
    window: &AppWindow,
    slot: &Arc<Mutex<Embedded>>,
    providers: &Arc<Mutex<Vec<hub::ProviderInfo>>>,
) {
    window.on_pack_action({
        let weak = window.as_weak();
        let slot = Arc::clone(slot);
        move |id, action| {
            let address = slot.lock().expect("the address lock").address.clone();
            if address.is_empty() {
                return;
            }
            let weak = weak.clone();
            let id = id.to_string();
            let action = action.to_string();
            std::thread::spawn(move || {
                let outcome = block_on(hub::pack_action(&address, &action, &id));
                let _ = slint::invoke_from_event_loop(move || {
                    let Some(window) = weak.upgrade() else {
                        return;
                    };
                    match outcome {
                        Ok(packs) => {
                            paint_packs(&window, &packs);
                            window.set_packs_message(
                                format!("the pack was {action}d; the list below is current").into(),
                            );
                        }
                        Err(error) => window.set_packs_message(error.message().into()),
                    }
                });
            });
        }
    });
}

#[allow(unused_variables)]
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn wire_settings_settings_discover(
    window: &AppWindow,
    slot: &Arc<Mutex<Embedded>>,
    providers: &Arc<Mutex<Vec<hub::ProviderInfo>>>,
) {
    window.on_settings_discover({
        let weak = window.as_weak();
        let slot = Arc::clone(slot);
        move |name, base_url, api_key| {
            let address = slot.lock().expect("the address lock").address.clone();
            let weak = weak.clone();
            std::thread::spawn(move || {
                let answer = block_on(hub::discover_catalog(
                    &address,
                    name.as_str(),
                    base_url.as_str(),
                    api_key.as_str(),
                ));
                let endpoint = base_url.to_string();
                let _ = slint::invoke_from_event_loop(move || {
                    let Some(window) = weak.upgrade() else {
                        return;
                    };
                    match answer {
                        Ok(discovered) => {
                            let joined = discovered.models.join(", ");
                            window.set_settings_models(joined.clone().into());
                            let rows = discovered_model_rows(&discovered, &endpoint, &joined);
                            window.set_settings_discovered_models(slint::ModelRc::new(
                                slint::VecModel::from(rows),
                            ));
                            window.set_settings_message(
                                format!(
                                    "{} chat models found. Prices are stored with the provider.",
                                    discovered.models.len()
                                )
                                .into(),
                            );
                        }
                        Err(error) => window.set_settings_message(error.message().into()),
                    }
                });
            });
        }
    });
}

#[allow(unused_variables)]
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn wire_settings_key_pool_refresh(
    window: &AppWindow,
    slot: &Arc<Mutex<Embedded>>,
    providers: &Arc<Mutex<Vec<hub::ProviderInfo>>>,
) {
    window.on_key_pool_refresh({
        let weak = window.as_weak();
        let slot = Arc::clone(slot);
        move || {
            let Some(window) = weak.upgrade() else {
                return;
            };
            let provider = window.get_settings_name().to_string();
            let address = slot.lock().expect("the address lock").address.clone();
            if address.is_empty() || provider.is_empty() {
                return;
            }
            let weak = weak.clone();
            std::thread::spawn(move || {
                let outcome = block_on(hub::provider_keys(&address, &provider));
                let _ = slint::invoke_from_event_loop(move || {
                    if let Some(window) = weak.upgrade() {
                        match outcome {
                            Ok(keys) => paint_keys(&window, &keys),
                            Err(error) => window.set_key_pool_message(error.message().into()),
                        }
                    }
                });
            });
        }
    });
}

#[allow(unused_variables)]
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn wire_settings_key_pool_add(
    window: &AppWindow,
    slot: &Arc<Mutex<Embedded>>,
    providers: &Arc<Mutex<Vec<hub::ProviderInfo>>>,
) {
    window.on_key_pool_add({
        let weak = window.as_weak();
        let slot = Arc::clone(slot);
        move |label, credential, tokens, micros, rate| {
            let Some(window) = weak.upgrade() else {
                return;
            };
            let provider = window.get_settings_name().to_string();
            let address = slot.lock().expect("the address lock").address.clone();
            let Some(tokens) = parse_tokens(tokens.as_str()) else {
                window.set_key_pool_message("the token cap is a whole number".into());
                return;
            };
            let Some(micros) = parse_micros(micros.as_str()) else {
                window.set_key_pool_message("the cost cap is a dollar amount".into());
                return;
            };
            let Some(rate) = parse_tokens(rate.as_str()) else {
                window.set_key_pool_message("the rate is a whole number of requests".into());
                return;
            };
            if address.is_empty() || provider.is_empty() {
                return;
            }
            let weak = weak.clone();
            std::thread::spawn(move || {
                let outcome = block_on(hub::provider_key_change(
                    &address,
                    &provider,
                    "add",
                    "",
                    label.as_str(),
                    credential.as_str(),
                    tokens,
                    micros,
                    rate,
                    0,
                    "",
                ));
                let _ = slint::invoke_from_event_loop(move || {
                    if let Some(window) = weak.upgrade() {
                        match outcome {
                            Ok(keys) => {
                                paint_keys(&window, &keys);
                                window.set_key_new_label("".into());
                                window.set_key_new_credential("".into());
                                window.set_key_new_tokens("".into());
                                window.set_key_new_micros("".into());
                                window.set_key_new_rate("".into());
                                window.set_key_pool_message(
                                    "Key stored. The value cannot be shown again.".into(),
                                );
                            }
                            Err(error) => window.set_key_pool_message(error.message().into()),
                        }
                    }
                });
            });
        }
    });
}

#[allow(unused_variables)]
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn wire_settings_key_pool_details(
    window: &AppWindow,
    slot: &Arc<Mutex<Embedded>>,
    providers: &Arc<Mutex<Vec<hub::ProviderInfo>>>,
) {
    window.on_key_pool_details({
        let weak = window.as_weak();
        move |id| {
            let Some(window) = weak.upgrade() else {
                return;
            };
            let id = id.to_string();
            if window.get_key_expanded().as_str() == id.as_str() {
                window.set_key_expanded("".into());
                return;
            }
            let Some(row) = window
                .get_key_rows()
                .iter()
                .find(|row| row.id.as_str() == id.as_str())
            else {
                return;
            };
            // The fields start from what the key holds, so a Save changes one thing rather than
            // silently rewriting the two caps the person did not touch.
            window.set_key_edit_tokens(
                if row.tokens_cap > 0 {
                    row.tokens_cap.to_string()
                } else {
                    String::new()
                }
                .into(),
            );
            window.set_key_edit_micros(
                if row.micros_cap > 0.0 {
                    format!("{:.2}", row.micros_cap)
                } else {
                    String::new()
                }
                .into(),
            );
            window.set_key_edit_rate(
                if row.rate_value > 0 {
                    row.rate_value.to_string()
                } else {
                    String::new()
                }
                .into(),
            );
            window.set_key_expanded(id.into());
        }
    });
}

#[allow(unused_variables)]
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn wire_settings_key_pool_caps(
    window: &AppWindow,
    slot: &Arc<Mutex<Embedded>>,
    providers: &Arc<Mutex<Vec<hub::ProviderInfo>>>,
) {
    window.on_key_pool_caps({
        let weak = window.as_weak();
        let slot = Arc::clone(slot);
        move |id, tokens, micros| {
            let Some(window) = weak.upgrade() else {
                return;
            };
            let provider = window.get_settings_name().to_string();
            let address = slot.lock().expect("the address lock").address.clone();
            let Some(tokens) = parse_tokens(tokens.as_str()) else {
                window.set_key_pool_message("the token cap is a whole number".into());
                return;
            };
            let Some(micros) = parse_micros(micros.as_str()) else {
                window.set_key_pool_message("the cost cap is a dollar amount".into());
                return;
            };
            if address.is_empty() || provider.is_empty() {
                return;
            }
            let weak = weak.clone();
            let id = id.to_string();
            std::thread::spawn(move || {
                let outcome = block_on(hub::provider_key_change(
                    &address, &provider, "set_caps", &id, "", "", tokens, micros, 0, 0, "",
                ));
                let _ = slint::invoke_from_event_loop(move || {
                    if let Some(window) = weak.upgrade() {
                        match outcome {
                            Ok(keys) => {
                                paint_keys(&window, &keys);
                                window.set_key_pool_message("Caps saved.".into());
                            }
                            Err(error) => window.set_key_pool_message(error.message().into()),
                        }
                    }
                });
            });
        }
    });
}

#[allow(unused_variables)]
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn wire_settings_key_pool_rate(
    window: &AppWindow,
    slot: &Arc<Mutex<Embedded>>,
    providers: &Arc<Mutex<Vec<hub::ProviderInfo>>>,
) {
    window.on_key_pool_rate({
        let weak = window.as_weak();
        let slot = Arc::clone(slot);
        move |id, rate| {
            let Some(window) = weak.upgrade() else {
                return;
            };
            let provider = window.get_settings_name().to_string();
            let address = slot.lock().expect("the address lock").address.clone();
            let Some(rate) = parse_tokens(rate.as_str()) else {
                window.set_key_pool_message("the rate is a whole number of requests".into());
                return;
            };
            if address.is_empty() || provider.is_empty() {
                return;
            }
            let weak = weak.clone();
            let id = id.to_string();
            std::thread::spawn(move || {
                let outcome = block_on(hub::provider_key_change(
                    &address, &provider, "set_rate", &id, "", "", 0, 0, rate, 0, "",
                ));
                let _ = slint::invoke_from_event_loop(move || {
                    if let Some(window) = weak.upgrade() {
                        match outcome {
                            Ok(keys) => {
                                paint_keys(&window, &keys);
                                window.set_key_pool_message("Rate saved.".into());
                            }
                            Err(error) => window.set_key_pool_message(error.message().into()),
                        }
                    }
                });
            });
        }
    });
}

#[allow(unused_variables)]
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn wire_settings_key_pool_pause(
    window: &AppWindow,
    slot: &Arc<Mutex<Embedded>>,
    providers: &Arc<Mutex<Vec<hub::ProviderInfo>>>,
) {
    window.on_key_pool_pause({
        let weak = window.as_weak();
        let slot = Arc::clone(slot);
        move |id, minutes, reason| {
            let Some(window) = weak.upgrade() else {
                return;
            };
            let provider = window.get_settings_name().to_string();
            let address = slot.lock().expect("the address lock").address.clone();
            pause_key(
                weak.clone(),
                address,
                provider,
                id.to_string(),
                minutes.to_string(),
                reason.to_string(),
            );
        }
    });
}

/// Pauses one key for the stated number of minutes, with an optional reason.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn pause_key(
    weak: slint::Weak<AppWindow>,
    address: String,
    provider: String,
    id: String,
    minutes: String,
    reason: String,
) {
    let Some(window) = weak.upgrade() else {
        return;
    };
    let Some(minutes) = parse_tokens(minutes.as_str()) else {
        window.set_key_pool_message("a pause is a whole number of minutes".into());
        return;
    };
    if minutes <= 0 {
        window.set_key_pool_message("a pause lasts at least one minute".into());
        return;
    }
    if address.is_empty() || provider.is_empty() {
        return;
    }
    let reason = match reason.trim() {
        "" => "paused by you".to_owned(),
        text => text.to_owned(),
    };
    let seconds = minutes.saturating_mul(60);
    std::thread::spawn(move || {
        let outcome = block_on(hub::provider_key_change(
            &address, &provider, "pause", &id, "", "", 0, 0, 0, seconds, &reason,
        ));
        let _ = slint::invoke_from_event_loop(move || {
            let Some(window) = weak.upgrade() else {
                return;
            };
            match outcome {
                Ok(keys) => {
                    paint_keys(&window, &keys);
                    window.set_key_pause_reason("".into());
                    window.set_key_pool_message(
                        format!("Key paused for {minutes} minute(s).").into(),
                    );
                }
                Err(error) => window.set_key_pool_message(error.message().into()),
            }
        });
    });
}

#[allow(unused_variables)]
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn wire_settings_key_pool_action(
    window: &AppWindow,
    slot: &Arc<Mutex<Embedded>>,
    providers: &Arc<Mutex<Vec<hub::ProviderInfo>>>,
) {
    window.on_key_pool_action({
        let weak = window.as_weak();
        let slot = Arc::clone(slot);
        move |action, id| {
            let Some(window) = weak.upgrade() else {
                return;
            };
            let provider = window.get_settings_name().to_string();
            let address = slot.lock().expect("the address lock").address.clone();
            if address.is_empty() || provider.is_empty() {
                return;
            }
            let action = action.to_string();
            let id = id.to_string();
            if action == "remove" {
                if window.get_key_remove_pending().as_str() != id.as_str() {
                    window.set_key_remove_pending(id.clone().into());
                    window.set_key_pool_message(
                        "Click Remove again to delete this key. Its usage history is kept.".into(),
                    );
                    return;
                }
                window.set_key_remove_pending("".into());
            } else {
                window.set_key_remove_pending("".into());
            }
            change_key(weak.clone(), address, provider, action, id);
        }
    });
}

/// Sends one key action and paints the pool it answers with.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn change_key(
    weak: slint::Weak<AppWindow>,
    address: String,
    provider: String,
    action: String,
    id: String,
) {
    std::thread::spawn(move || {
        let outcome = block_on(hub::provider_key_change(
            &address, &provider, &action, &id, "", "", 0, 0, 0, 0, "",
        ));
        let _ = slint::invoke_from_event_loop(move || {
            let Some(window) = weak.upgrade() else {
                return;
            };
            match outcome {
                Ok(keys) => {
                    let test = keys.test.clone();
                    paint_keys(&window, &keys);
                    if let Some(test) = test {
                        window.set_key_pool_message(test.message.into());
                    }
                }
                Err(error) => window.set_key_pool_message(error.message().into()),
            }
        });
    });
}

#[allow(unused_variables)]
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn wire_settings_settings_refresh(
    window: &AppWindow,
    slot: &Arc<Mutex<Embedded>>,
    providers: &Arc<Mutex<Vec<hub::ProviderInfo>>>,
) {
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

#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn manage_range_key(range: &str) -> &'static str {
    match range {
        "24h" => "24h",
        "7d" => "7d",
        _ => "1h",
    }
}

/// The words a person reads for a range.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn manage_range_label(range: &str) -> &'static str {
    match manage_range_key(range) {
        "24h" => "Last 24 hours",
        "7d" => "Last 7 days",
        _ => "Last hour",
    }
}

/// The spend card's label: the range is a query, so the card says which one it answered.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn manage_spend_label(range: &str) -> &'static str {
    match manage_range_key(range) {
        "24h" => "Spend · this day",
        "7d" => "Spend · last 7 days",
        _ => "Spend · this hour",
    }
}

/// The Costs grouping the hub accepts for a tab index.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn manage_cost_group(group: i32) -> &'static str {
    match group {
        1 => "model",
        2 => "provider",
        _ => "agent",
    }
}

/// Millionths of a dollar as money, never rounded down to a false zero.
///
/// Micros under a cent keep six decimals so a tiny estimate is still visible; at a cent and above
/// the amount is rounded to cents, which is the unit a bill uses. An unpriced call is handled by
/// [`manage_cost_text`], not here.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn fmt_money(micros: i64) -> String {
    let micros = micros.max(0);
    if micros == 0 {
        return "$0.00".to_owned();
    }
    if micros < 10_000 {
        format!("${}.{:06}", micros / 1_000_000, micros % 1_000_000)
    } else {
        let cents = (micros + 5_000) / 10_000;
        format!("${}.{:02}", cents / 100, cents % 100)
    }
}

/// Tokens as a compact count: 142,000 reads as `142k`, and a small run keeps its number.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn fmt_tokens(tokens: i64) -> String {
    let tokens = tokens.max(0);
    if tokens < 1_000 {
        return tokens.to_string();
    }
    if tokens < 1_000_000 {
        if tokens >= 100_000 {
            let thousands = (tokens + 500) / 1_000;
            if thousands >= 1_000 {
                return "1.0M".to_owned();
            }
            return format!("{thousands}k");
        }
        let tenths = (tokens + 50) / 100;
        if tenths % 10 == 0 {
            format!("{}k", tenths / 10)
        } else {
            format!("{}.{}k", tenths / 10, tenths % 10)
        }
    } else {
        let tenths = (tokens + 50_000) / 100_000;
        if tenths % 10 == 0 {
            format!("{}M", tenths / 10)
        } else {
            format!("{}.{}M", tenths / 10, tenths % 10)
        }
    }
}

/// The cost of a set of calls, where an unpriced call is a fact and never `$0.00`.
///
/// `calls == 0` is an empty range, not a free one. A range with only unpriced calls says
/// `unpriced`. A range whose calls are priced at zero says `$0.00`, because that is what the ledger
/// actually reports.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn manage_cost_text(cost_micros: i64, unpriced_calls: i64, calls: i64) -> String {
    if calls <= 0 {
        "—".to_owned()
    } else if cost_micros == 0 && unpriced_calls > 0 {
        "unpriced".to_owned()
    } else {
        fmt_money(cost_micros)
    }
}

/// The unpriced part of a detail line, or nothing when every call had a price.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn manage_unpriced_note(unpriced_calls: i64) -> String {
    if unpriced_calls > 0 {
        format!("{unpriced_calls} unpriced")
    } else {
        String::new()
    }
}

/// Seconds as a compact elapsed time: `42s`, `1m 18s`, `2h 04m`.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn fmt_elapsed(seconds: i64) -> String {
    let seconds = seconds.max(0);
    if seconds < 60 {
        format!("{seconds}s")
    } else if seconds < 3_600 {
        format!("{}m {:02}s", seconds / 60, seconds % 60)
    } else {
        format!("{}h {:02}m", seconds / 3_600, (seconds % 3_600) / 60)
    }
}

/// A UTC clock for the read time, so a stale answer is visible without a local timezone.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn utc_clock(seconds: i64) -> String {
    let seconds = seconds.rem_euclid(86_400);
    format!(
        "{:02}:{:02}:{:02}",
        seconds / 3_600,
        (seconds % 3_600) / 60,
        seconds % 60
    )
}

/// The chart label of an hourly bucket. The ledger stores UTC seconds, so the label is UTC.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn hour_label(hour: i64) -> String {
    format!("{:02}:00", hour.rem_euclid(86_400) / 3_600)
}

/// The chart label of a day bucket, counted from the Unix epoch (a Thursday).
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn day_label(hour: i64) -> String {
    const NAMES: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];
    let days = hour.div_euclid(86_400);
    let index = (days + 4).rem_euclid(7) as usize;
    NAMES[index].to_owned()
}

/// One column of the spend chart, after hourly or daily grouping.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
#[derive(Clone, Debug)]
struct ManageBucket {
    label: String,
    amount: String,
    calls: String,
    fraction: f32,
}

/// Groups the ledger's hourly buckets into at most one column per hour for a day and one per day
/// for a week, then scales every bar against the peak. Empty hours are not invented.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn manage_buckets(hours: &[hub::UsageHour], range: &str) -> Vec<ManageBucket> {
    use std::collections::BTreeMap;

    let daily = manage_range_key(range) == "7d";
    let mut grouped: BTreeMap<i64, (i64, i64, i64)> = BTreeMap::new();
    for hour in hours {
        let key = if daily {
            hour.hour.div_euclid(86_400) * 86_400
        } else {
            hour.hour.div_euclid(3_600) * 3_600
        };
        let entry = grouped.entry(key).or_insert((0, 0, 0));
        entry.0 = entry.0.saturating_add(hour.totals.cost_micros);
        entry.1 = entry.1.saturating_add(hour.totals.calls);
        entry.2 = entry.2.saturating_add(hour.totals.unpriced_calls);
    }
    let peak = grouped.values().map(|row| row.0).max().unwrap_or(0);
    grouped
        .into_iter()
        .map(|(key, (cost, calls, unpriced))| ManageBucket {
            label: if daily {
                day_label(key)
            } else {
                hour_label(key)
            },
            amount: manage_cost_text(cost, unpriced, calls),
            calls: if calls == 1 {
                "1 call".to_owned()
            } else {
                format!("{calls} calls")
            },
            fraction: if peak > 0 {
                (cost as f32 / peak as f32).clamp(0.0, 1.0)
            } else {
                0.0
            },
        })
        .collect()
}

/// The name a ledger key belongs to, or a word that says the ledger named something the window
/// cannot resolve. It never invents a bot.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn manage_bot_name(key: &str, bots: &[hub::BotInfo]) -> String {
    if key.is_empty() {
        return "unattributed".to_owned();
    }
    bots.iter()
        .find(|bot| bot.id == key || bot.name == key)
        .map_or_else(|| key.to_owned(), |bot| bot.name.clone())
}

/// Draws the Overview from the ledger and the window's own bot list.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn paint_manage_overview(
    window: &AppWindow,
    overview: &hub::UsageOverview,
    bots: &[hub::BotInfo],
    now: i64,
) {
    let range = manage_range_key(window.get_manage_range().as_str());
    let totals = overview.totals;
    window.set_manage_kpis(slint::ModelRc::new(slint::VecModel::from(manage_kpis(
        overview, range,
    ))));
    window.set_manage_hours(slint::ModelRc::new(slint::VecModel::from(manage_hours(
        overview, range,
    ))));
    window.set_manage_agents(slint::ModelRc::new(slint::VecModel::from(
        manage_agent_rows(overview, bots),
    )));
    window.set_manage_active(slint::ModelRc::new(slint::VecModel::from(
        manage_active_rows(overview, bots, now),
    )));
    window.set_manage_attention(slint::ModelRc::new(slint::VecModel::from(
        manage_attention(overview, bots, totals),
    )));
}

/// The five headline numbers of the Overview.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn manage_kpis(overview: &hub::UsageOverview, range: &str) -> Vec<ManageKpi> {
    let totals = overview.totals;
    let active_agents: std::collections::BTreeSet<&str> = overview
        .active
        .iter()
        .map(|call| call.bot_id.as_str())
        .collect();
    let spend_detail = if totals.calls == 0 {
        "no calls in this range".to_owned()
    } else {
        let unpriced = manage_unpriced_note(totals.unpriced_calls);
        if unpriced.is_empty() {
            format!("{} calls · provider-reported", totals.calls)
        } else {
            format!("{} calls · {unpriced} · estimates marked", totals.calls)
        }
    };
    vec![
        ManageKpi {
            label: manage_spend_label(range).into(),
            value: manage_cost_text(totals.cost_micros, totals.unpriced_calls, totals.calls).into(),
            detail: spend_detail.into(),
        },
        ManageKpi {
            label: "Tokens".into(),
            value: fmt_tokens(totals.tokens()).into(),
            detail: format!(
                "{} in · {} out",
                fmt_tokens(totals.input_tokens),
                fmt_tokens(totals.output_tokens)
            )
            .into(),
        },
        ManageKpi {
            label: "Active agents".into(),
            value: active_agents.len().to_string().into(),
            detail: if overview.active.is_empty() {
                "no call running now".to_owned()
            } else {
                format!(
                    "{} running call{} now",
                    overview.active.len(),
                    if overview.active.len() == 1 { "" } else { "s" }
                )
            }
            .into(),
        },
        ManageKpi {
            label: "Queue · approvals".into(),
            value: format!("{} / {}", overview.queue_depth, overview.approvals_pending).into(),
            detail: format!(
                "{} message{} waiting · {} approval{} pending",
                overview.queue_depth,
                if overview.queue_depth == 1 { "" } else { "s" },
                overview.approvals_pending,
                if overview.approvals_pending == 1 {
                    ""
                } else {
                    "s"
                }
            )
            .into(),
        },
        ManageKpi {
            label: "Calls".into(),
            value: totals.calls.to_string().into(),
            detail: if totals.unpriced_calls > 0 {
                format!(
                    "{} · in this range",
                    manage_unpriced_note(totals.unpriced_calls)
                )
            } else {
                "in this range".to_owned()
            }
            .into(),
        },
    ]
}

/// The hourly spend bars.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn manage_hours(overview: &hub::UsageOverview, range: &str) -> Vec<ManageHour> {
    manage_buckets(&overview.hours, range)
        .into_iter()
        .map(|bucket| ManageHour {
            label: bucket.label.into(),
            amount: bucket.amount.into(),
            calls: bucket.calls.into(),
            fraction: bucket.fraction,
        })
        .collect()
}

/// One row per bot, then any ledger group whose bot the window cannot resolve.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn manage_agent_rows(overview: &hub::UsageOverview, bots: &[hub::BotInfo]) -> Vec<ManageAgentRow> {
    let mut rows: Vec<(i64, String, ManageAgentRow)> = Vec::new();
    let mut matched = std::collections::BTreeSet::new();
    for bot in bots {
        let group = overview
            .agents
            .iter()
            .enumerate()
            .find(|(_, group)| group.key == bot.id || group.key == bot.name);
        if let Some((index, _)) = group {
            matched.insert(index);
        }
        let totals = group.map_or_else(hub::UsageTotals::default, |(_, group)| group.totals);
        let running = overview
            .active
            .iter()
            .find(|call| call.bot_id == bot.id || call.bot_id == bot.name);
        rows.push((
            totals.cost_micros,
            bot.name.clone(),
            manage_agent_for_bot(bot, totals, running),
        ));
    }
    for (index, group) in overview.agents.iter().enumerate() {
        if matched.contains(&index) {
            continue;
        }
        rows.push((
            group.totals.cost_micros,
            manage_bot_name(&group.key, bots),
            manage_agent_for_unlisted(group, bots),
        ));
    }
    rows.sort_by(|left, right| {
        right
            .0
            .cmp(&left.0)
            .then_with(|| left.1.to_lowercase().cmp(&right.1.to_lowercase()))
    });
    rows.into_iter().map(|(_, _, row)| row).collect()
}

/// One bot's row in the Team table.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn manage_agent_for_bot(
    bot: &hub::BotInfo,
    totals: hub::UsageTotals,
    running: Option<&hub::UsageActive>,
) -> ManageAgentRow {
    let task = running.map_or_else(String::new, |call| {
        // The ledger has no task title and this screen never reads a prompt. The current activity
        // it can prove is the model call itself.
        if call.model.is_empty() {
            "model call running".to_owned()
        } else {
            format!("model call · {}", call.model)
        }
    });
    let context = running.map_or_else(
        || "—".to_owned(),
        |call| {
            if call.estimated {
                format!("~{}", fmt_tokens(call.input_tokens))
            } else {
                fmt_tokens(call.input_tokens)
            }
        },
    );
    let state = if !bot.enabled {
        "disabled".to_owned()
    } else if bot.computer.is_empty() {
        "ready".to_owned()
    } else {
        bot.computer.clone()
    };
    let role = if bot.role.is_empty() {
        "bot".to_owned()
    } else {
        bot.role.clone()
    };
    ManageAgentRow {
        name: bot.name.clone().into(),
        role: role.into(),
        state: state.into(),
        task: task.into(),
        context: context.into(),
        cost: manage_cost_text(totals.cost_micros, totals.unpriced_calls, totals.calls).into(),
        detail: manage_calls_detail(totals).into(),
    }
}

/// A ledger group whose bot the window cannot resolve.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn manage_agent_for_unlisted(group: &hub::UsageGroup, bots: &[hub::BotInfo]) -> ManageAgentRow {
    let name = manage_bot_name(&group.key, bots);
    ManageAgentRow {
        name: name.clone().into(),
        role: "unlisted bot".into(),
        state: "—".into(),
        task: "".into(),
        context: "—".into(),
        cost: manage_cost_text(
            group.totals.cost_micros,
            group.totals.unpriced_calls,
            group.totals.calls,
        )
        .into(),
        detail: manage_calls_detail(group.totals).into(),
    }
}

/// The short "how many calls, and were any unpriced" line.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn manage_calls_detail(totals: hub::UsageTotals) -> String {
    if totals.calls == 0 {
        return "no calls in this range".to_owned();
    }
    let unpriced = manage_unpriced_note(totals.unpriced_calls);
    if unpriced.is_empty() {
        format!("{} calls", totals.calls)
    } else {
        format!("{} calls · {unpriced}", totals.calls)
    }
}

/// The calls running right now.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn manage_active_rows(
    overview: &hub::UsageOverview,
    bots: &[hub::BotInfo],
    now: i64,
) -> Vec<ManageActiveRow> {
    overview
        .active
        .iter()
        .map(|call| {
            let name = manage_bot_name(&call.bot_id, bots);
            let model = if call.model.is_empty() {
                "the router chooses".to_owned()
            } else {
                call.model.clone()
            };
            let cost = if call.cost_micros == 0 && call.estimated {
                "unpriced".to_owned()
            } else {
                fmt_money(call.cost_micros)
            };
            let state = if call.estimated {
                format!(
                    "{} · estimate",
                    if call.status.is_empty() {
                        "running"
                    } else {
                        &call.status
                    }
                )
            } else if call.status.is_empty() {
                "running".to_owned()
            } else {
                call.status.clone()
            };
            ManageActiveRow {
                name: name.into(),
                model: model.into(),
                tokens: format!(
                    "{} in / {} out",
                    fmt_tokens(call.input_tokens),
                    fmt_tokens(call.output_tokens)
                )
                .into(),
                elapsed: fmt_elapsed(now.saturating_sub(call.started_at)).into(),
                cost: cost.into(),
                state: state.into(),
            }
        })
        .collect()
}

/// The things a manager should look at now.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn manage_attention(
    overview: &hub::UsageOverview,
    bots: &[hub::BotInfo],
    totals: hub::UsageTotals,
) -> Vec<ManageAttentionRow> {
    let mut attention: Vec<ManageAttentionRow> = Vec::new();
    if overview.approvals_pending > 0 {
        attention.push(ManageAttentionRow {
            title: "Approvals waiting".into(),
            detail: format!(
                "{} approval{} usable now. The dashboard cannot approve one; the decision belongs where the action is.",
                overview.approvals_pending,
                if overview.approvals_pending == 1 { "" } else { "s" }
            )
            .into(),
            tone: "warn".into(),
        });
    }
    if overview.queue_depth > 0 {
        attention.push(ManageAttentionRow {
            title: "Messages queued".into(),
            detail: format!(
                "{} message{} waiting behind a running turn.",
                overview.queue_depth,
                if overview.queue_depth == 1 { "" } else { "s" }
            )
            .into(),
            tone: "info".into(),
        });
    }
    if totals.unpriced_calls > 0 {
        attention.push(ManageAttentionRow {
            title: "Calls without a price".into(),
            detail: format!(
                "{} call{} in this range have no price. They are counted, marked unpriced, and never shown as $0.00.",
                totals.unpriced_calls,
                if totals.unpriced_calls == 1 { "" } else { "s" }
            )
            .into(),
            tone: "warn".into(),
        });
    }
    for call in overview.active.iter().filter(|call| call.estimated).take(3) {
        let name = manage_bot_name(&call.bot_id, bots);
        attention.push(ManageAttentionRow {
            title: format!("Estimate running: {name}").into(),
            detail: format!(
                "{} on {}. Tokens and cost stay an estimate until the provider reports.",
                name,
                if call.model.is_empty() {
                    "the router's choice"
                } else {
                    &call.model
                }
            )
            .into(),
            tone: "info".into(),
        });
    }
    attention
}

/// Draws the Costs view from one grouped read.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn paint_manage_costs(
    window: &AppWindow,
    grouped: &hub::UsageGrouped,
    range: &str,
    bots: &[hub::BotInfo],
) {
    let totals = grouped.totals;
    window.set_manage_cost_total(
        manage_cost_text(totals.cost_micros, totals.unpriced_calls, totals.calls).into(),
    );
    let unpriced = manage_unpriced_note(totals.unpriced_calls);
    window.set_manage_cost_detail(
        format!(
            "{} calls · {} in / {} out · {}{}",
            totals.calls,
            fmt_tokens(totals.input_tokens),
            fmt_tokens(totals.output_tokens),
            manage_range_label(range),
            if unpriced.is_empty() {
                String::new()
            } else {
                format!(" · {unpriced}")
            }
        )
        .into(),
    );

    let mut groups: Vec<&hub::UsageGroup> = grouped.groups.iter().collect();
    groups.sort_by(|left, right| {
        right
            .totals
            .cost_micros
            .cmp(&left.totals.cost_micros)
            .then_with(|| left.key.cmp(&right.key))
    });
    let peak = groups
        .iter()
        .map(|group| group.totals.cost_micros)
        .max()
        .unwrap_or(0);
    let rows: Vec<ManageCostRow> = groups
        .into_iter()
        .map(|group| {
            let group_totals = group.totals;
            let share = if totals.cost_micros > 0 {
                format!(
                    "{}%",
                    ((group_totals.cost_micros as f64 / totals.cost_micros as f64) * 100.0).round()
                        as i64
                )
            } else {
                String::new()
            };
            let unpriced = manage_unpriced_note(group_totals.unpriced_calls);
            ManageCostRow {
                name: if group.key.is_empty() {
                    "unattributed".into()
                } else if grouped.group == "agent" {
                    manage_bot_name(&group.key, bots).into()
                } else {
                    group.key.clone().into()
                },
                detail: format!(
                    "{} calls · {} tokens{}",
                    group_totals.calls,
                    fmt_tokens(group_totals.tokens()),
                    if unpriced.is_empty() {
                        String::new()
                    } else {
                        format!(" · {unpriced}")
                    }
                )
                .into(),
                amount: manage_cost_text(
                    group_totals.cost_micros,
                    group_totals.unpriced_calls,
                    group_totals.calls,
                )
                .into(),
                share: share.into(),
                fraction: if peak > 0 {
                    (group_totals.cost_micros as f32 / peak as f32).clamp(0.0, 1.0)
                } else {
                    0.0
                },
            }
        })
        .collect();
    window.set_manage_costs(slint::ModelRc::new(slint::VecModel::from(rows)));
}

/// Draws the Runs table from the ledger's run history.
///
/// A call that named no run is labelled "single call"; it is not given an invented run name. A
/// running row shows its elapsed time against the read's clock, and its cost stays an estimate.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn paint_manage_runs(window: &AppWindow, runs: &hub::UsageRuns, bots: &[hub::BotInfo], now: i64) {
    let rows: Vec<ManageRunRow> = runs
        .runs
        .iter()
        .map(|run| manage_run_row(run, bots, now))
        .collect();
    window.set_manage_runs(slint::ModelRc::new(slint::VecModel::from(rows)));
}

/// One row of the run history: what ran, for how long, and what it cost.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn manage_run_row(run: &hub::UsageRun, bots: &[hub::BotInfo], now: i64) -> ManageRunRow {
    let name = if run.synthetic {
        "single call".to_owned()
    } else {
        let short: String = run.run_id.chars().take(8).collect();
        if run.run_id.chars().count() > 8 {
            format!("{short}…")
        } else {
            short
        }
    };
    let end = if run.finished_at > 0 {
        run.finished_at
    } else {
        now
    };
    let cost = if run.cost_micros == 0 && (run.unpriced || run.unpriced_calls > 0) {
        "unpriced".to_owned()
    } else {
        fmt_money(run.cost_micros)
    };
    let calls = if run.calls == 1 {
        "1 call".to_owned()
    } else {
        format!("{} calls", run.calls)
    };
    let detail = if run.synthetic {
        format!(
            "no run id · {calls} · started {} UTC",
            utc_clock(run.started_at)
        )
    } else {
        format!("{calls} · started {} UTC", utc_clock(run.started_at))
    };
    ManageRunRow {
        name: name.into(),
        model: run.model.clone().into(),
        agent: manage_bot_name(&run.bot_id, bots).into(),
        duration: fmt_elapsed(end.saturating_sub(run.started_at).max(0)).into(),
        tokens: fmt_tokens(run.tokens()).into(),
        cost: cost.into(),
        outcome: run.status.clone().into(),
        detail: detail.into(),
    }
}

/// Draws the Team view. The installation card lists the owner and the installation's agents; no
/// member is invented. The team cards below are built by [`manage_team_cards`] from the hub's read.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn paint_manage_team(window: &AppWindow, bots: &[hub::BotInfo], squad: &hub::SquadInfo) {
    let squad_name = if squad.on && !squad.id.is_empty() {
        squad.name.clone()
    } else {
        String::new()
    };
    let mut rows = vec![ManageTeamRow {
        name: "This installation's owner".into(),
        role: "owner".into(),
        squad: "".into(),
        detail: "this installation · all agents".into(),
        tag: "owner".into(),
    }];
    for bot in bots {
        let squad_member = squad.members.iter().find(|member| member.name == bot.name);
        let mut role = squad_member
            .map(|member| member.role.clone())
            .filter(|role| !role.is_empty())
            .unwrap_or_else(|| {
                if bot.role.is_empty() {
                    "bot".to_owned()
                } else {
                    bot.role.clone()
                }
            });
        if squad_member.is_some_and(|member| member.supervisor) {
            role.push_str(" · supervisor");
        }
        let model = if bot.model.is_empty() {
            "the router chooses".to_owned()
        } else {
            bot.model.clone()
        };
        let state = if !bot.enabled {
            "disabled".to_owned()
        } else if bot.computer.is_empty() {
            "ready".to_owned()
        } else {
            bot.computer.clone()
        };
        rows.push(ManageTeamRow {
            name: bot.name.clone().into(),
            role: role.into(),
            squad: if squad_member.is_some() {
                squad_name.clone()
            } else {
                String::new()
            }
            .into(),
            detail: format!("{model} · {state}").into(),
            tag: "agent".into(),
        });
    }
    window.set_manage_team(slint::ModelRc::new(slint::VecModel::from(rows)));
}

/// One member spend line: cost and calls, or "unpriced" when the model has no price.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn manage_person_spend(spend: &hub::UsageTotals) -> String {
    if spend.calls == 0 {
        return "no calls in this range".to_owned();
    }
    let cost = manage_cost_text(spend.cost_micros, spend.unpriced_calls, spend.calls);
    format!("{cost} · {} call(s)", spend.calls)
}

/// Escapes one CSV field: quotes are doubled and a field with a comma, quote, or newline is quoted.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn csv_field(value: &str) -> String {
    if value.contains([',', '"', '\n', '\r']) {
        format!("\"{}\"", value.replace('"', "\"\""))
    } else {
        value.to_owned()
    }
}

/// Joins CSV fields into one line.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn csv_line(fields: &[String]) -> String {
    fields
        .iter()
        .map(|field| csv_field(field))
        .collect::<Vec<_>>()
        .join(",")
}

/// The visible Team tab as a CSV file: teams, members, role bindings, invitations, and per-person
/// spend only where the hub gave it to this viewer. Empty values mean "not visible", never zero.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn team_csv(read: &hub::UsageTeamRead, now: i64) -> String {
    let mut lines = Vec::new();
    lines.push(
        "team_id,team_name,team_slug,per_person_visible,row_kind,name,status,role,scope_type,scope_name,calls,input_tokens,output_tokens,tokens,cost_micros,unpriced_calls,invitation,invitation_state,expires_at"
            .to_owned(),
    );
    for team in &read.teams {
        let visible = if team.per_person { "true" } else { "false" };
        let mut row = |kind: &str,
                       name: &str,
                       status: &str,
                       role: &str,
                       scope_type: &str,
                       scope_name: &str,
                       spend: Option<&hub::UsageTotals>,
                       invitation: &str,
                       invitation_state: &str,
                       expires_at: i64| {
            let fields = vec![
                team.id.clone(),
                team.name.clone(),
                team.slug.clone(),
                visible.to_owned(),
                kind.to_owned(),
                name.to_owned(),
                status.to_owned(),
                role.to_owned(),
                scope_type.to_owned(),
                scope_name.to_owned(),
                spend.map_or_else(String::new, |totals| totals.calls.to_string()),
                spend.map_or_else(String::new, |totals| totals.input_tokens.to_string()),
                spend.map_or_else(String::new, |totals| totals.output_tokens.to_string()),
                spend.map_or_else(String::new, |totals| totals.tokens().to_string()),
                spend.map_or_else(String::new, |totals| totals.cost_micros.to_string()),
                spend.map_or_else(String::new, |totals| totals.unpriced_calls.to_string()),
                invitation.to_owned(),
                invitation_state.to_owned(),
                if expires_at > 0 {
                    expires_at.to_string()
                } else {
                    String::new()
                },
            ];
            lines.push(csv_line(&fields));
        };
        row("team", &team.name, "", "", "", "", None, "", "", 0);
        for member in &team.members {
            let spend = if team.per_person {
                member.spend.as_ref()
            } else {
                None
            };
            row(
                "member",
                &member.name,
                &member.status,
                "",
                "",
                "",
                spend,
                "",
                "",
                0,
            );
        }
        for binding in &team.bindings {
            row(
                "binding",
                &binding.member,
                "",
                &binding.role,
                &binding.scope_type,
                &binding.scope_name,
                None,
                "",
                "",
                0,
            );
        }
        for invitation in &team.invitations {
            let state = if invitation.accepted {
                "accepted"
            } else if invitation.revoked {
                "revoked"
            } else if invitation.expires_at > 0 && invitation.expires_at <= now {
                "expired"
            } else {
                "open"
            };
            let who = if invitation.email.is_empty() {
                "link"
            } else {
                invitation.email.as_str()
            };
            row(
                "invitation",
                who,
                "",
                &invitation.role,
                &invitation.scope_type,
                &invitation.scope_name,
                None,
                who,
                state,
                invitation.expires_at,
            );
        }
    }
    lines.join("\n") + "\n"
}

/// Builds the team cards from the hub's Team read. Per-person spend is shown only where the hub
/// set `per_person` and supplied it on the member; otherwise the card says aggregate only.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn manage_team_cards(read: &hub::UsageTeamRead, now: i64) -> Vec<ManageTeamCard> {
    read.teams
        .iter()
        .map(|team| {
            let members = if team.members.is_empty() {
                "No member in this team.".to_owned()
            } else {
                team.members
                    .iter()
                    .map(|member| {
                        let base = format!("{} · {}", member.name, member.status);
                        if team.per_person {
                            member.spend.as_ref().map_or(base.clone(), |spend| {
                                format!("{base} · {}", manage_person_spend(spend))
                            })
                        } else {
                            base
                        }
                    })
                    .collect::<Vec<_>>()
                    .join("\n")
            };
            let bindings = if team.bindings.is_empty() {
                "No role is bound. A role grants nothing without a binding.".to_owned()
            } else {
                team.bindings
                    .iter()
                    .map(|binding| {
                        format!(
                            "{} · {} · {} {}",
                            binding.member,
                            binding.role,
                            binding.scope_type,
                            binding.scope_name
                        )
                    })
                    .collect::<Vec<_>>()
                    .join("\n")
            };
            let invitations = if team.invitations.is_empty() {
                "No invitation.".to_owned()
            } else {
                team.invitations
                    .iter()
                    .map(|invitation| {
                        let state = if invitation.accepted {
                            "accepted"
                        } else if invitation.revoked {
                            "revoked"
                        } else if invitation.expires_at > 0 && invitation.expires_at <= now {
                            "expired"
                        } else {
                            "open"
                        };
                        let who = if invitation.email.is_empty() {
                            "link".to_owned()
                        } else {
                            invitation.email.clone()
                        };
                        let left = if state == "open" {
                            format!(
                                " · {} left",
                                invitation_when((invitation.expires_at - now).max(0))
                            )
                        } else {
                            String::new()
                        };
                        format!(
                            "{} · {} {} · {} · {state}{left}",
                            invitation.role,
                            invitation.scope_type,
                            invitation.scope_name,
                            who
                        )
                    })
                    .collect::<Vec<_>>()
                    .join("\n")
            };
            let note = if team.per_person {
                "Per-person spend is visible for this team.".to_owned()
            } else {
                "Aggregate only: per-person spend needs the installation owner, a team owner, or a role with usage.read bound on this team.".to_owned()
            };
            let detail = format!(
                "slug {} · {} member(s) · {} binding(s) · {} invitation(s)",
                team.slug,
                team.members.len(),
                team.bindings.len(),
                team.invitations.len()
            );
            ManageTeamCard {
                id: team.id.clone().into(),
                name: team.name.clone().into(),
                detail: detail.into(),
                note: note.into(),
                members: members.into(),
                bindings: bindings.into(),
                invitations: invitations.into(),
            }
        })
        .collect()
}

/// Draws the Team cards and the range aggregate note.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn paint_manage_teams(window: &AppWindow, read: &hub::UsageTeamRead, now: i64) {
    let totals = read.totals;
    let summary = format!(
        "This range: {} · {} call(s) · aggregate",
        manage_cost_text(totals.cost_micros, totals.unpriced_calls, totals.calls),
        totals.calls
    );
    window.set_manage_team_summary(summary.into());
    window.set_manage_team_cards(slint::ModelRc::new(slint::VecModel::from(
        manage_team_cards(read, now),
    )));
}

/// Empties the team cards so a failed read leaves no stale members or spend on screen.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn clear_manage_teams(window: &AppWindow) {
    window.set_manage_team_cards(slint::ModelRc::new(slint::VecModel::from(Vec::<
        ManageTeamCard,
    >::new())));
    window.set_manage_team_summary(slint::SharedString::default());
}

/// Empties the Overview so a failed read does not leave yesterday's numbers on screen.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn clear_manage_overview(window: &AppWindow) {
    window.set_manage_kpis(slint::ModelRc::new(slint::VecModel::from(
        Vec::<ManageKpi>::new(),
    )));
    window.set_manage_hours(slint::ModelRc::new(slint::VecModel::from(
        Vec::<ManageHour>::new(),
    )));
    window.set_manage_agents(slint::ModelRc::new(slint::VecModel::from(Vec::<
        ManageAgentRow,
    >::new())));
    window.set_manage_active(slint::ModelRc::new(slint::VecModel::from(Vec::<
        ManageActiveRow,
    >::new())));
    window.set_manage_attention(slint::ModelRc::new(slint::VecModel::from(Vec::<
        ManageAttentionRow,
    >::new())));
}

/// Reads the Manager dashboard state so the top-bar entry appears without a restart.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn load_management(window: &AppWindow, slot: &Arc<Mutex<Embedded>>) {
    let address = slot.lock().expect("the address lock").address.clone();
    if address.is_empty() {
        return;
    }
    let weak = window.as_weak();
    std::thread::spawn(move || {
        let outcome = block_on(hub::management(&address));
        let _ = slint::invoke_from_event_loop(move || {
            let Some(window) = weak.upgrade() else {
                return;
            };
            match outcome {
                Ok(state) => paint_management(&window, &state),
                Err(error) => {
                    // A hub that cannot answer leaves the last known switch alone rather than
                    // guessing, and records why the Settings page has no fresh state.
                    window.set_management_available(false);
                    window.set_management_message(error.message().into());
                }
            }
        });
    });
}

/// Reads the Overview, the Costs grouping, and the heads for the current range.
///
/// The two reads are independent: the KPI cards do not wait for the Costs tab, and a Costs refusal
/// does not blank the Overview. The bot list is snapshotted before the thread starts, so a ledger
/// identifier is resolved against the same names that were on screen when the request was made.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn load_manage(window: &AppWindow, slot: &Arc<Mutex<Embedded>>, workspace: &Arc<Mutex<Workspace>>) {
    let address = slot.lock().expect("the address lock").address.clone();
    if address.is_empty() {
        window.set_manage_message("The hub is not answering yet.".into());
        return;
    }
    window.set_manage_message(slint::SharedString::default());
    let range = manage_range_key(window.get_manage_range().as_str()).to_owned();
    let group = manage_cost_group(window.get_manage_cost_group()).to_owned();
    let (bots, squad) = {
        // Only the bot list and the selected squad's labels are needed: the screen never reads a
        // conversation or a prompt.
        let state = workspace.lock().expect("the workspace lock");
        (state.bots.clone(), state.squad.clone())
    };
    spawn_manage_read(window.as_weak(), address, range, group, bots, squad);
}

/// Reads the four ledger views on a thread, then applies them on the window's thread.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn spawn_manage_read(
    weak: slint::Weak<AppWindow>,
    address: String,
    range: String,
    group: String,
    bots: Vec<hub::BotInfo>,
    squad: hub::SquadInfo,
) {
    std::thread::spawn(move || {
        let overview = block_on(hub::usage_overview(&address, &range));
        let costs = block_on(hub::usage_grouped(&address, &range, &group));
        let runs = block_on(hub::usage_runs(&address, &range));
        let team = block_on(hub::usage_team(&address, &range));
        let now = aerie_core::now_unix();
        let _ = slint::invoke_from_event_loop(move || {
            let Some(window) = weak.upgrade() else {
                return;
            };
            apply_manage_overview(&window, overview, &bots, now);
            apply_manage_costs(&window, costs, &range, &bots);
            apply_manage_runs(&window, runs, &bots, now);
            apply_manage_team(&window, team, &bots, &squad, now);
            window.set_manage_as_of(format!("read-only · updated {} UTC", utc_clock(now)).into());
        });
    });
}

/// Draws the Overview, or empties it so a failed read does not leave yesterday's numbers.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn apply_manage_overview(
    window: &AppWindow,
    overview: std::result::Result<hub::UsageOverview, aerie_core::AerieError>,
    bots: &[hub::BotInfo],
    now: i64,
) {
    match overview {
        Ok(overview) => paint_manage_overview(window, &overview, bots, now),
        Err(error) => {
            clear_manage_overview(window);
            window.set_manage_message(error.message().into());
        }
    }
}

/// Draws the Costs view, or clears it and keeps any earlier message.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn apply_manage_costs(
    window: &AppWindow,
    costs: std::result::Result<hub::UsageGrouped, aerie_core::AerieError>,
    range: &str,
    bots: &[hub::BotInfo],
) {
    match costs {
        Ok(costs) => paint_manage_costs(window, &costs, range, bots),
        Err(error) => {
            window.set_manage_costs(slint::ModelRc::new(slint::VecModel::from(Vec::<
                ManageCostRow,
            >::new(
            ))));
            window.set_manage_cost_total("".into());
            window.set_manage_cost_detail("".into());
            if window.get_manage_message().is_empty() {
                window.set_manage_message(error.message().into());
            }
        }
    }
}

/// Draws the run history, or clears it and keeps any earlier message.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn apply_manage_runs(
    window: &AppWindow,
    runs: std::result::Result<hub::UsageRuns, aerie_core::AerieError>,
    bots: &[hub::BotInfo],
    now: i64,
) {
    match runs {
        Ok(runs) => paint_manage_runs(window, &runs, bots, now),
        Err(error) => {
            window.set_manage_runs(slint::ModelRc::new(slint::VecModel::from(Vec::<
                ManageRunRow,
            >::new(
            ))));
            if window.get_manage_message().is_empty() {
                window.set_manage_message(error.message().into());
            }
        }
    }
}

/// Draws the Team tab from the hub's read, or clears the team cards and keeps the installation rows.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn apply_manage_team(
    window: &AppWindow,
    team: std::result::Result<hub::UsageTeamRead, aerie_core::AerieError>,
    bots: &[hub::BotInfo],
    squad: &hub::SquadInfo,
    now: i64,
) {
    paint_manage_team(window, bots, squad);
    match team {
        Ok(team) => paint_manage_teams(window, &team, now),
        Err(error) => {
            clear_manage_teams(window);
            if window.get_manage_message().is_empty() {
                window.set_manage_message(error.message().into());
            }
        }
    }
}

/// Connects the Manage view to the window and the ledger, and keeps it current while it is open.
///
/// The timer is returned because a Slint timer stops when it is dropped: the caller keeps it for
/// the life of the window. A tick while Manage is closed does nothing, so a hidden surface makes no
/// request (the rule the hub view follows too).
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn wire_manage(
    window: &AppWindow,
    slot: &Arc<Mutex<Embedded>>,
    workspace: &Arc<Mutex<Workspace>>,
) -> std::rc::Rc<slint::Timer> {
    window.on_manage_open_request({
        let weak = window.as_weak();
        let slot = Arc::clone(slot);
        let workspace = Arc::clone(workspace);
        move || {
            let Some(window) = weak.upgrade() else {
                return;
            };
            if window.get_wizard_open() {
                return;
            }
            // The entry is hidden while the switch is off; a direct open is refused with the reason
            // rather than drawing zeroes as if the ledger were empty.
            if !window.get_management_dashboard() {
                window.set_chat_message(
                    "The manager dashboard is off. The owner can enable it in Settings → Management."
                        .into(),
                );
                return;
            }
            window.set_settings_open(false);
            window.set_hub_open(false);
            {
                let mut state = workspace.lock().expect("the workspace lock");
                state.hub.open = false;
            }
            window.set_manage_open(true);
            window.set_manage_tab(0);
            window.set_manage_message(slint::SharedString::default());
            load_manage(&window, &slot, &workspace);
        }
    });

    window.on_manage_close({
        let weak = window.as_weak();
        move || {
            if let Some(window) = weak.upgrade() {
                window.set_manage_open(false);
            }
        }
    });

    window.on_manage_range_changed({
        let weak = window.as_weak();
        let slot = Arc::clone(slot);
        let workspace = Arc::clone(workspace);
        move |range| {
            let Some(window) = weak.upgrade() else {
                return;
            };
            let range = manage_range_key(range.as_str());
            window.set_manage_range(range.into());
            window.set_manage_range_label(manage_range_label(range).into());
            load_manage(&window, &slot, &workspace);
        }
    });

    window.on_manage_tab_changed({
        let weak = window.as_weak();
        let slot = Arc::clone(slot);
        let workspace = Arc::clone(workspace);
        move |tab| {
            let Some(window) = weak.upgrade() else {
                return;
            };
            window.set_manage_tab(tab.clamp(0, 3));
            // Entering Costs re-reads the selected grouping, so a tab is never stale against the
            // range it is labelled with.
            load_manage(&window, &slot, &workspace);
        }
    });

    window.on_manage_cost_group_changed({
        let weak = window.as_weak();
        let slot = Arc::clone(slot);
        let workspace = Arc::clone(workspace);
        move |group| {
            let Some(window) = weak.upgrade() else {
                return;
            };
            window.set_manage_cost_group(group.clamp(0, 2));
            window.set_manage_tab(1);
            load_manage(&window, &slot, &workspace);
        }
    });

    window.on_manage_team_csv_export({
        let weak = window.as_weak();
        let slot = Arc::clone(slot);
        move |path| {
            let Some(window) = weak.upgrade() else {
                return;
            };
            let path = path.trim().to_owned();
            if path.is_empty() {
                window.set_manage_team_csv_message("Name a file to write the export to.".into());
                return;
            }
            let address = slot.lock().expect("the address lock").address.clone();
            if address.is_empty() {
                window.set_manage_team_csv_message("The hub is not answering yet.".into());
                return;
            }
            let range = manage_range_key(window.get_manage_range().as_str()).to_owned();
            window.set_manage_team_csv_message("Exporting…".into());
            let weak = weak.clone();
            std::thread::spawn(move || {
                let now = aerie_core::now_unix();
                let outcome = block_on(hub::usage_team(&address, &range)).and_then(|read| {
                    let csv = team_csv(&read, now);
                    let rows = csv.lines().count().saturating_sub(1);
                    std::fs::write(&path, csv.as_bytes()).map_err(|error| {
                        aerie_core::AerieError::Invalid(format!("cannot write {path}: {error}"))
                    })?;
                    Ok::<_, aerie_core::AerieError>((rows, path.clone()))
                });
                let _ = slint::invoke_from_event_loop(move || {
                    let Some(window) = weak.upgrade() else {
                        return;
                    };
                    match outcome {
                        Ok((rows, path)) => window.set_manage_team_csv_message(
                            format!("Exported {rows} row(s) to {path}").into(),
                        ),
                        Err(error) => window.set_manage_team_csv_message(error.message().into()),
                    }
                });
            });
        }
    });

    // The ledger changes while a call runs. A five-second tick is the same fallback the design
    // names, and it does nothing while the surface is closed.
    let timer = std::rc::Rc::new(slint::Timer::default());
    {
        let weak = window.as_weak();
        let slot = Arc::clone(slot);
        let workspace = Arc::clone(workspace);
        timer.start(
            slint::TimerMode::Repeated,
            std::time::Duration::from_secs(5),
            move || {
                let Some(window) = weak.upgrade() else {
                    return;
                };
                if window.get_manage_open() {
                    load_manage(&window, &slot, &workspace);
                }
            },
        );
    }
    timer
}

#[cfg(not(any(target_os = "android", target_os = "ios")))]
/// Paints the manager switches from the hub's answer.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn paint_management(window: &AppWindow, state: &hub::ManagementState) {
    window.set_management_available(true);
    window.set_management_dashboard(state.dashboard_enabled);
    window.set_management_broadcast(state.broadcast_enabled);
    window.set_management_broadcast_scope(state.broadcast_scope.clone().into());
    window.set_management_broadcast_scope_index(i32::from(state.broadcast_scope == "public"));
    window.set_management_broadcast_token(state.broadcast_token.clone().into());
    window.set_management_broadcast_url(state.broadcast_url.clone().into());
    window.set_management_message(slint::SharedString::default());
    // Off is off: a Manage view that is already open closes rather than showing a refused read.
    if !state.dashboard_enabled && window.get_manage_open() {
        window.set_manage_open(false);
    }
}

/// Connects the Settings → Management switches to the hub.
///
/// Both controls read a hub property and never toggle themselves. A failed write leaves the switch
/// showing the hub's old state and puts the refusal in the one-line message.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn wire_management(window: &AppWindow, slot: &Arc<Mutex<Embedded>>) {
    window.on_management_dashboard_toggle({
        let weak = window.as_weak();
        let slot = Arc::clone(slot);
        move |enabled| {
            submit_management(
                weak.clone(),
                Arc::clone(&slot),
                if enabled {
                    "dashboard-on"
                } else {
                    "dashboard-off"
                },
                None,
                false,
            );
        }
    });
    window.on_management_broadcast_toggle({
        let weak = window.as_weak();
        let slot = Arc::clone(slot);
        move |enabled| {
            let scope = weak
                .upgrade()
                .map(|window| {
                    if window.get_management_broadcast_scope().as_str() == "public" {
                        "public"
                    } else {
                        "lan"
                    }
                })
                .unwrap_or("lan");
            submit_management(
                weak.clone(),
                Arc::clone(&slot),
                if enabled {
                    "broadcast-on"
                } else {
                    "broadcast-off"
                },
                enabled.then_some(scope),
                true,
            );
        }
    });
    window.on_management_broadcast_scope_changed({
        let weak = window.as_weak();
        let slot = Arc::clone(slot);
        move |scope| {
            let Some(window) = weak.upgrade() else {
                return;
            };
            let scope = if scope.as_str() == "public" {
                "public"
            } else {
                "lan"
            };
            window.set_management_broadcast_scope(scope.into());
            window.set_management_broadcast_scope_index(i32::from(scope == "public"));
            // Off is a local choice that travels with the next enable. On is persisted now by the
            // same broadcast-on action, which keeps the token and records the new scope.
            if window.get_management_broadcast() {
                submit_management(
                    weak.clone(),
                    Arc::clone(&slot),
                    "broadcast-on",
                    Some(scope),
                    false,
                );
            }
        }
    });
    window.on_management_broadcast_rotate({
        let weak = window.as_weak();
        let slot = Arc::clone(slot);
        move || {
            submit_management(
                weak.clone(),
                Arc::clone(&slot),
                "broadcast-rotate",
                None,
                true,
            );
        }
    });
    wire_management_url(window, slot);

    window.on_management_broadcast_check({
        let weak = window.as_weak();
        move |url| {
            let Some(window) = weak.upgrade() else {
                return;
            };
            let url = url.to_string();
            window.set_management_broadcast_health("Reading…".into());
            let weak = weak.clone();
            std::thread::spawn(move || {
                let outcome = block_on(hub::broadcast_health(&url));
                let _ = slint::invoke_from_event_loop(move || {
                    let Some(window) = weak.upgrade() else {
                        return;
                    };
                    match outcome {
                        Ok(health) => {
                            let ffmpeg = health
                                .ffmpeg
                                .as_deref()
                                .and_then(|version| version.lines().next())
                                .unwrap_or("no ffmpeg installed (optional)");
                            let scope = if health.scope.is_empty() {
                                String::new()
                            } else {
                                format!(" · scope {}", health.scope)
                            };
                            window.set_management_broadcast_health(
                                format!(
                                    "{} bots · {} TV viewer(s) · {}{} · {}",
                                    health.bots,
                                    health.ts_viewers,
                                    if health.hls_running {
                                        "HLS running"
                                    } else {
                                        "HLS idle"
                                    },
                                    scope,
                                    ffmpeg
                                )
                                .into(),
                            );
                        }
                        Err(error) => {
                            window.set_management_broadcast_health(error.message().into());
                        }
                    }
                });
            });
        }
    });
}

/// Saves the broadcast process's address, so the next open starts with it.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn wire_management_url(window: &AppWindow, slot: &Arc<Mutex<Embedded>>) {
    window.on_management_broadcast_url_save({
        let weak = window.as_weak();
        let slot = Arc::clone(slot);
        move |url| {
            let Some(window) = weak.upgrade() else {
                return;
            };
            let address = slot.lock().expect("the address lock").address.clone();
            if address.is_empty() {
                return;
            }
            let url = url.to_string();
            window.set_management_message("Saving…".into());
            let weak = weak.clone();
            std::thread::spawn(move || {
                let outcome = block_on(hub::management_set_broadcast_url(&address, &url));
                let _ = slint::invoke_from_event_loop(move || {
                    let Some(window) = weak.upgrade() else {
                        return;
                    };
                    match outcome {
                        Ok(state) => {
                            paint_management(&window, &state);
                            window.set_management_message("Broadcast address saved.".into());
                        }
                        Err(error) => window.set_management_message(error.message().into()),
                    }
                });
            });
        }
    });
}

#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn submit_management(
    weak: slint::Weak<AppWindow>,
    slot: Arc<Mutex<Embedded>>,
    action: &'static str,
    scope: Option<&'static str>,
    show_token: bool,
) {
    let Some(window) = weak.upgrade() else {
        return;
    };
    let address = slot.lock().expect("the address lock").address.clone();
    if address.is_empty() {
        return;
    }
    window.set_management_message("Saving…".into());
    std::thread::spawn(move || {
        let outcome = block_on(hub::management_change(&address, action, scope));
        let _ = slint::invoke_from_event_loop(move || {
            let Some(window) = weak.upgrade() else {
                return;
            };
            match outcome {
                Ok(state) => {
                    paint_management(&window, &state);
                    if show_token && !state.broadcast_token.is_empty() {
                        window.set_management_message(
                            format!("Broadcast token (shown once): {}", state.broadcast_token)
                                .into(),
                        );
                    }
                }
                Err(error) => window.set_management_message(error.message().into()),
            }
        });
    });
}

/// Draws the budgets and permissions board.
///
/// The selectors keep their place across a read, so raising a cap does not move the
/// person to another bot. A written answer is the whole board, which is why one save
/// redraws every field from what the store holds rather than from the form.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn paint_limits(
    window: &AppWindow,
    board: &hub::LimitsBoard,
    bot: Option<usize>,
    squad: Option<usize>,
) {
    window.set_limits_available(true);
    window.set_limits_message(slint::SharedString::default());
    window.set_limits_meaning(board.meaning.clone().into());
    let names: Vec<slint::SharedString> = board
        .bots
        .iter()
        .map(|row| row.name.clone().into())
        .collect();
    window.set_limits_bot_names(slint::ModelRc::new(slint::VecModel::from(names)));
    let squads: Vec<slint::SharedString> = board
        .squads
        .iter()
        .map(|row| row.name.clone().into())
        .collect();
    window.set_limits_squad_names(slint::ModelRc::new(slint::VecModel::from(squads)));
    let tools: Vec<slint::SharedString> =
        board.tools.iter().map(|tool| tool.clone().into()).collect();
    window.set_limits_tool_catalogue(slint::ModelRc::new(slint::VecModel::from(tools)));

    let bot_index =
        bot.unwrap_or_else(|| usize::try_from(window.get_limits_bot_index()).unwrap_or(0));
    let bot_index = if board.bots.is_empty() {
        0
    } else {
        bot_index.min(board.bots.len() - 1)
    };
    window.set_limits_bot_index(i32::try_from(bot_index).unwrap_or(0));
    paint_bot_limits(window, board.bots.get(bot_index));

    let squad_index =
        squad.unwrap_or_else(|| usize::try_from(window.get_limits_squad_index()).unwrap_or(0));
    let squad_index = if board.squads.is_empty() {
        0
    } else {
        squad_index.min(board.squads.len() - 1)
    };
    window.set_limits_squad_index(i32::try_from(squad_index).unwrap_or(0));
    paint_squad_limits(window, board.squads.get(squad_index));
}

/// Puts one bot's budget, lists, and spend in the fields, or clears them.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn paint_bot_limits(window: &AppWindow, bot: Option<&hub::BotLimits>) {
    let Some(bot) = bot else {
        window.set_limits_daily_tokens("0".into());
        window.set_limits_monthly_micros("0".into());
        window.set_limits_projects(slint::SharedString::default());
        window.set_limits_tools(slint::SharedString::default());
        window.set_limits_spend(slint::SharedString::default());
        return;
    };
    window.set_limits_daily_tokens(bot.daily_tokens.to_string().into());
    window.set_limits_monthly_micros(bot.monthly_cost_micros.to_string().into());
    window.set_limits_projects(bot.projects.join(", ").into());
    window.set_limits_tools(bot.tools.join(", ").into());
    window.set_limits_spend(
        format!(
            "Spent today: {} tokens · this month: {} micro-units",
            bot.spent_today_tokens, bot.spent_month_micros
        )
        .into(),
    );
}

/// Puts one squad's pool and spend in the fields, or clears them.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn paint_squad_limits(window: &AppWindow, squad: Option<&hub::SquadLimits>) {
    let Some(squad) = squad else {
        window.set_limits_squad_daily_tokens("0".into());
        window.set_limits_squad_monthly_micros("0".into());
        window.set_limits_squad_spend(slint::SharedString::default());
        return;
    };
    window.set_limits_squad_daily_tokens(squad.daily_tokens.to_string().into());
    window.set_limits_squad_monthly_micros(squad.monthly_cost_micros.to_string().into());
    window.set_limits_squad_spend(
        format!(
            "Spent today: {} tokens · this month: {} micro-units",
            squad.spent_today_tokens, squad.spent_month_micros
        )
        .into(),
    );
}

/// Reads the limits board and paints it, keeping the selected rows.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn load_limits(window: &AppWindow, slot: &Arc<Mutex<Embedded>>) {
    let address = slot.lock().expect("the address lock").address.clone();
    if address.is_empty() {
        return;
    }
    let bot = usize::try_from(window.get_limits_bot_index()).ok();
    let squad = usize::try_from(window.get_limits_squad_index()).ok();
    let weak = window.as_weak();
    std::thread::spawn(move || {
        let outcome = block_on(hub::limits(&address));
        let _ = slint::invoke_from_event_loop(move || {
            let Some(window) = weak.upgrade() else {
                return;
            };
            match outcome {
                Ok(board) => paint_limits(&window, &board, bot, squad),
                Err(error) => {
                    window.set_limits_available(false);
                    window.set_limits_message(error.message().into());
                }
            }
        });
    });
}

/// Connects Settings → Budgets and permissions to the hub's `/window/limits` route.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn wire_limits(window: &AppWindow, slot: &Arc<Mutex<Embedded>>) {
    window.on_limits_refresh({
        let weak = window.as_weak();
        let slot = Arc::clone(slot);
        move || {
            if let Some(window) = weak.upgrade() {
                load_limits(&window, &slot);
            }
        }
    });
    window.on_limits_bot_chosen({
        let weak = window.as_weak();
        let slot = Arc::clone(slot);
        move |index| {
            if let Some(window) = weak.upgrade() {
                window.set_limits_bot_index(index);
                load_limits(&window, &slot);
            }
        }
    });
    window.on_limits_squad_chosen({
        let weak = window.as_weak();
        let slot = Arc::clone(slot);
        move |index| {
            if let Some(window) = weak.upgrade() {
                window.set_limits_squad_index(index);
                load_limits(&window, &slot);
            }
        }
    });
    window.on_limits_tool_pick({
        let weak = window.as_weak();
        move |tool| {
            let Some(window) = weak.upgrade() else {
                return;
            };
            let mut tools = split_limits(window.get_limits_tools().as_str());
            let tool = tool.trim().to_owned();
            if !tool.is_empty() && !tools.iter().any(|known| known == &tool) {
                tools.push(tool);
            }
            window.set_limits_tools(tools.join(", ").into());
        }
    });
    window.on_limits_bot_save({
        let weak = window.as_weak();
        let slot = Arc::clone(slot);
        move |daily, monthly| {
            let Some(window) = weak.upgrade() else {
                return;
            };
            let Some(bot) = selected_limit_name(&window, true) else {
                return;
            };
            let Some((daily, monthly)) = parsed_limits(&window, daily.as_str(), monthly.as_str())
            else {
                return;
            };
            submit_limits(&weak, &slot, move |address| {
                block_on(hub::save_bot_budget(&address, &bot, daily, monthly))
            });
        }
    });
    window.on_limits_projects_save({
        let weak = window.as_weak();
        let slot = Arc::clone(slot);
        move |projects| {
            let Some(window) = weak.upgrade() else {
                return;
            };
            let Some(bot) = selected_limit_name(&window, true) else {
                return;
            };
            let projects = split_limits(projects.as_str());
            submit_limits(&weak, &slot, move |address| {
                block_on(hub::save_bot_projects(&address, &bot, &projects))
            });
        }
    });
    window.on_limits_tools_save({
        let weak = window.as_weak();
        let slot = Arc::clone(slot);
        move |tools| {
            let Some(window) = weak.upgrade() else {
                return;
            };
            let Some(bot) = selected_limit_name(&window, true) else {
                return;
            };
            let tools = split_limits(tools.as_str());
            submit_limits(&weak, &slot, move |address| {
                block_on(hub::save_bot_tools(&address, &bot, &tools))
            });
        }
    });
    window.on_limits_squad_save({
        let weak = window.as_weak();
        let slot = Arc::clone(slot);
        move |daily, monthly| {
            let Some(window) = weak.upgrade() else {
                return;
            };
            let Some(squad) = selected_limit_name(&window, false) else {
                return;
            };
            let Some((daily, monthly)) = parsed_limits(&window, daily.as_str(), monthly.as_str())
            else {
                return;
            };
            submit_limits(&weak, &slot, move |address| {
                block_on(hub::save_squad_budget(&address, &squad, daily, monthly))
            });
        }
    });
}

/// The bot or squad named by the selected row.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn selected_limit_name(window: &AppWindow, bot: bool) -> Option<String> {
    if bot {
        let index = usize::try_from(window.get_limits_bot_index()).ok()?;
        window
            .get_limits_bot_names()
            .row_data(index)
            .map(|name| name.to_string())
    } else {
        let index = usize::try_from(window.get_limits_squad_index()).ok()?;
        window
            .get_limits_squad_names()
            .row_data(index)
            .map(|name| name.to_string())
    }
}

/// Reads the two integer fields, or puts the reason on the card and returns none.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn parsed_limits(window: &AppWindow, daily: &str, monthly: &str) -> Option<(i64, i64)> {
    let daily = daily.trim().parse::<i64>();
    let monthly = monthly.trim().parse::<i64>();
    match (daily, monthly) {
        (Ok(daily), Ok(monthly)) => Some((daily, monthly)),
        _ => {
            window.set_limits_message("A budget is a whole number; use 0 for no cap.".into());
            None
        }
    }
}

/// Splits a comma-separated list, dropping empty entries and repeats.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn split_limits(text: &str) -> Vec<String> {
    let mut list: Vec<String> = Vec::new();
    for entry in text.split(',') {
        let entry = entry.trim();
        if !entry.is_empty() && !list.iter().any(|known| known == entry) {
            list.push(entry.to_owned());
        }
    }
    list
}

/// Posts one limits change on a thread and redraws from the board it answers with.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn submit_limits<F>(weak: &slint::Weak<AppWindow>, slot: &Arc<Mutex<Embedded>>, save: F)
where
    F: FnOnce(String) -> std::result::Result<hub::LimitsBoard, aerie_core::AerieError>
        + Send
        + 'static,
{
    let Some(window) = weak.upgrade() else {
        return;
    };
    let address = slot.lock().expect("the address lock").address.clone();
    if address.is_empty() {
        return;
    }
    window.set_limits_message("Saving…".into());
    let weak = weak.clone();
    std::thread::spawn(move || {
        let outcome = save(address);
        let _ = slint::invoke_from_event_loop(move || {
            let Some(window) = weak.upgrade() else {
                return;
            };
            match outcome {
                Ok(board) => {
                    paint_limits(&window, &board, None, None);
                    window.set_limits_message("Saved.".into());
                }
                Err(error) => window.set_limits_message(error.message().into()),
            }
        });
    });
}

/// Watches recent mailbox traffic while the map is open.
///
/// Read mailbox, run state and pending approvals every two seconds until close.
/// Slint advances each message independently between reads.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn spawn_hub_dots(
    window: &AppWindow,
    slot: &Arc<Mutex<Embedded>>,
    workspace: &Arc<Mutex<Workspace>>,
) {
    let weak = window.as_weak();
    let slot = Arc::clone(slot);
    let workspace = Arc::clone(workspace);
    let generation = workspace
        .lock()
        .expect("the workspace lock")
        .hub
        .open_generation;
    let _ = std::thread::Builder::new()
        .name("aerie-hub-dots".to_owned())
        .spawn(move || {
            loop {
                if !hub_dots_open(&workspace, generation) {
                    return;
                }
                poll_hub_dots(&weak, &slot, &workspace, generation);
                std::thread::sleep(std::time::Duration::from_secs(2));
            }
        });
}

/// Whether the map is still the same open view that started this watcher.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn hub_dots_open(workspace: &Arc<Mutex<Workspace>>, generation: i64) -> bool {
    let state = workspace.lock().expect("the workspace lock");
    state.hub.open && state.hub.open_generation == generation
}

/// One loopback read of recent traffic, applied only when the dots changed.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn poll_hub_dots(
    weak: &slint::Weak<AppWindow>,
    slot: &Arc<Mutex<Embedded>>,
    workspace: &Arc<Mutex<Workspace>>,
    generation: i64,
) {
    let address = slot.lock().expect("the address lock").address.clone();
    if address.is_empty() {
        return;
    }
    let since = aerie_core::now_unix().saturating_sub(hub_view::DOT_SECONDS);
    let (messages, page, pending) = block_on(async {
        tokio::join!(
            hub::recent(&address, since, 100),
            hub::trace(&address, 0),
            hub::privileges(&address)
        )
    });
    let waiting = pending
        .ok()
        .map(|items| items.into_iter().map(|p| p.subject).collect());
    {
        let mut state = workspace.lock().expect("workspace");
        if !state.hub.open || state.hub.open_generation != generation {
            return;
        }
        let activity = hub_dashboard::update_feed(&mut state, page.ok(), waiting, messages.is_ok());
        let mut list = messages.unwrap_or_else(|_| state.hub.recent.clone());
        for message in &mut list {
            message.body = String::new();
        }
        let changed = state
            .hub
            .recent
            .iter()
            .map(|m| &m.message_id)
            .ne(list.iter().map(|m| &m.message_id));
        if !changed && !activity {
            return;
        }
        if changed {
            state.hub.recent = list;
            state.hub.dots_at = aerie_core::now_unix();
            state.hub.dots_revision = state.hub.dots_revision.saturating_add(1);
        }
    }
    let weak = weak.clone();
    let workspace = Arc::clone(workspace);
    let _ = slint::invoke_from_event_loop(move || {
        if let Some(window) = weak.upgrade() {
            paint_hub(&window, &workspace);
        }
    });
}

/// Connects the hub view to the window's own data.
///
/// Read the roster and history on open. Only poll for activity while the map is open.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn wire_hub(
    window: &AppWindow,
    slot: &Arc<Mutex<Embedded>>,
    workspace: &Arc<Mutex<Workspace>>,
) -> std::rc::Rc<slint::Timer> {
    hub_dashboard::wire(window, slot, workspace);
    window.on_hub_open_request({
        let weak = window.as_weak();
        let slot = Arc::clone(slot);
        let workspace = Arc::clone(workspace);
        move || open_hub(weak.clone(), Arc::clone(&slot), Arc::clone(&workspace))
    });

    window.on_hub_close({
        let weak = window.as_weak();
        let workspace = Arc::clone(workspace);
        move || close_hub(weak.clone(), Arc::clone(&workspace))
    });

    window.on_hub_hit({
        let weak = window.as_weak();
        move |x, y, unit| {
            let Some(window) = weak.upgrade() else { return };
            let nodes = window.get_hub_nodes();
            if let Some(index) = hub_view::nearest(
                nodes
                    .iter()
                    .map(|n| (n.nx * unit, n.ny * unit, n.radius * unit)),
                x,
                y,
            ) && let Ok(index) = i32::try_from(index)
            {
                window.invoke_hub_pick(index);
            }
        }
    });
    window.on_hub_pick({
        let weak = window.as_weak();
        let workspace = Arc::clone(workspace);
        move |index| pick_hub_node(weak.clone(), Arc::clone(&workspace), index)
    });

    window.on_hub_open_conversation({
        let weak = window.as_weak();
        let slot = Arc::clone(slot);
        let workspace = Arc::clone(workspace);
        move || open_hub_conversation(weak.clone(), Arc::clone(&slot), Arc::clone(&workspace))
    });

    window.on_hub_mode_changed({
        let weak = window.as_weak();
        let workspace = Arc::clone(workspace);
        move |mode| set_hub_mode(weak.clone(), Arc::clone(&workspace), mode)
    });

    window.on_hub_motion_toggle({
        let weak = window.as_weak();
        let workspace = Arc::clone(workspace);
        move || toggle_hub_motion(weak.clone(), Arc::clone(&workspace))
    });

    window.on_hub_orbit({
        let weak = window.as_weak();
        let workspace = Arc::clone(workspace);
        move |dx, dy| orbit_hub(weak.clone(), Arc::clone(&workspace), dx, dy)
    });

    window.on_hub_zoom({
        let weak = window.as_weak();
        let workspace = Arc::clone(workspace);
        move |delta| zoom_hub(weak.clone(), Arc::clone(&workspace), delta)
    });

    window.on_hub_gl_orbit({
        let weak = window.as_weak();
        let slot = Arc::clone(slot);
        let workspace = Arc::clone(workspace);
        move || {
            let Some(window) = weak.upgrade() else {
                return;
            };
            let _ = (&slot, &workspace);
            #[cfg(all(feature = "gl-orbit", target_os = "linux"))]
            {
                gl_orbit::toggle(&window, &workspace);
            }
            #[cfg(not(all(feature = "gl-orbit", target_os = "linux")))]
            {
                let address = slot.lock().expect("the address lock").address.clone();
                if address.is_empty() {
                    window.set_hub_gl_message("the hub is not ready yet".into());
                    return;
                }
                let binary = std::env::current_exe()
                    .ok()
                    .and_then(|path| path.parent().map(|parent| parent.join("aerie-orbit")));
                let Some(binary) = binary.filter(|path| path.is_file()) else {
                    window.set_hub_gl_message(
                        "this build has no GL orbit binary; build aerie-orbit with --features gl"
                            .into(),
                    );
                    return;
                };
                match hub::orbit_command(&binary, &address).and_then(|mut command| {
                    command.spawn().map_err(|error| {
                        aerie_core::AerieError::Config(format!("spawn aerie-orbit: {error}"))
                    })
                }) {
                    Ok(_) => window.set_hub_gl_message("GL orbit opened in its own window".into()),
                    Err(error) => window
                        .set_hub_gl_message(format!("the GL orbit did not start: {error}").into()),
                }
            }
        }
    });

    // A running call's badge has to move while it runs: the ledger is re-read every five seconds,
    // and only while the map is open. Finishing the call replaces the estimate in the same row, so
    // the next tick shows the provider's numbers.
    let timer = std::rc::Rc::new(slint::Timer::default());
    {
        let weak = window.as_weak();
        let slot = Arc::clone(slot);
        let workspace = Arc::clone(workspace);
        timer.start(
            slint::TimerMode::Repeated,
            std::time::Duration::from_secs(5),
            move || tick_hub_usage(weak.clone(), Arc::clone(&slot), Arc::clone(&workspace)),
        );
    }
    timer
}

/// Opens the hub map and starts the reads that decorate it.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn open_hub(
    weak: slint::Weak<AppWindow>,
    slot: Arc<Mutex<Embedded>>,
    workspace: Arc<Mutex<Workspace>>,
) {
    let Some(window) = weak.upgrade() else {
        return;
    };
    if window.get_wizard_open() {
        return;
    }
    let address = slot.lock().expect("the address lock").address.clone();
    window.set_hub_loopback(address.clone().into());
    window.set_settings_open(false);
    window.set_manage_open(false);
    window.set_hub_open(true);
    {
        let mut state = workspace.lock().expect("the workspace lock");
        state.hub.open = true;
        state.hub.dots_at = aerie_core::now_unix();
        state.hub.dots_revision = state.hub.dots_revision.saturating_add(1);
        state.hub.open_generation = state.hub.open_generation.saturating_add(1);
    }
    hub_dashboard::open(&window, &workspace, address.clone());
    paint_hub(&window, &workspace);
    spawn_hub_dots(&window, &slot, &workspace);
    // The cost overlay reads the manager's ledger. A dashboard that is off answers not-found;
    // the map still draws, without prices.
    refresh_hub_usage(weak, workspace, address);
}

/// Closes the hub map. The conversation behind it was never unmounted.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn close_hub(weak: slint::Weak<AppWindow>, workspace: Arc<Mutex<Workspace>>) {
    let Some(window) = weak.upgrade() else {
        return;
    };
    {
        let mut state = workspace.lock().expect("the workspace lock");
        state.hub.open = false;
    }
    if window.get_hub_wallboard() {
        hub_dashboard::wallboard(&window, &workspace, false);
    }
    #[cfg(all(feature = "gl-orbit", target_os = "linux"))]
    gl_orbit::release(&window, &workspace);
    window.set_hub_open(false);
}

/// Inspect a node without changing the conversation or composer.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn pick_hub_node(weak: slint::Weak<AppWindow>, workspace: Arc<Mutex<Workspace>>, index: i32) {
    let Ok(index) = usize::try_from(index) else {
        return;
    };
    let Some(window) = weak.upgrade() else {
        return;
    };
    let Some(node) = window.get_hub_nodes().row_data(index) else {
        return;
    };
    {
        let mut state = workspace.lock().expect("the workspace lock");
        state.hub.selected = node.id.to_string();
        state.hub.dashboard.follow = false;
    }
    window.set_hub_follow(false);
    paint_hub(&window, &workspace);
}

/// Leaves the map for the conversation of the selected bot.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn open_hub_conversation(
    weak: slint::Weak<AppWindow>,
    slot: Arc<Mutex<Embedded>>,
    workspace: Arc<Mutex<Workspace>>,
) {
    let Some(window) = weak.upgrade() else {
        return;
    };
    let selected = workspace
        .lock()
        .expect("the workspace lock")
        .hub
        .selected
        .clone();
    let Some(node) = window
        .get_hub_nodes()
        .iter()
        .find(|node| node.id.as_str() == selected)
    else {
        return;
    };
    let Ok(bot) = usize::try_from(node.bot_index) else {
        return;
    };
    {
        let mut state = workspace.lock().expect("the workspace lock");
        if state
            .bots
            .get(bot)
            .is_none_or(|b| hub_view::bot_id(b, bot) != selected)
        {
            return;
        }
        state.selected = bot;
    }
    close_hub(weak.clone(), workspace.clone());
    window.set_bot_index(i32::try_from(bot).unwrap_or(0));
    paint_bots(&window, &workspace);
    paint_chat(&window, &workspace);
    paint_context(&window, &workspace);
    refresh_selected(&window, &slot, &workspace);
}

/// Switches the map between its 2D and 3D projection.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn set_hub_mode(
    weak: slint::Weak<AppWindow>,
    workspace: Arc<Mutex<Workspace>>,
    mode: slint::SharedString,
) {
    let Some(window) = weak.upgrade() else {
        return;
    };
    let mode = if mode.as_str() == "3d" { "3d" } else { "2d" };
    {
        let mut state = workspace.lock().expect("the workspace lock");
        state.hub.mode = mode.to_owned();
        state.hub.camera = hub_view::Camera::for_mode(mode);
    }
    #[cfg(all(feature = "gl-orbit", target_os = "linux"))]
    if mode == "2d" {
        gl_orbit::release(&window, &workspace);
    }
    paint_hub(&window, &workspace);
}

/// Pauses or resumes the orbit's motion.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn toggle_hub_motion(weak: slint::Weak<AppWindow>, workspace: Arc<Mutex<Workspace>>) {
    let Some(window) = weak.upgrade() else {
        return;
    };
    if window.get_reduced_motion() {
        return;
    }
    {
        let mut state = workspace.lock().expect("the workspace lock");
        state.hub.motion = !state.hub.motion;
    }
    paint_hub(&window, &workspace);
}

/// Turns the orbit.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn orbit_hub(weak: slint::Weak<AppWindow>, workspace: Arc<Mutex<Workspace>>, dx: f32, dy: f32) {
    let Some(window) = weak.upgrade() else {
        return;
    };
    {
        let mut state = workspace.lock().expect("the workspace lock");
        state.hub.camera = hub_view::orbit(&state.hub.camera, dx, dy);
    }
    paint_hub(&window, &workspace);
}

/// Zooms the orbit.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn zoom_hub(weak: slint::Weak<AppWindow>, workspace: Arc<Mutex<Workspace>>, delta: f32) {
    let Some(window) = weak.upgrade() else {
        return;
    };
    {
        let mut state = workspace.lock().expect("the workspace lock");
        state.hub.camera = hub_view::zoom(&state.hub.camera, delta);
    }
    paint_hub(&window, &workspace);
}

/// Reads the manager's hourly ledger into the map's cost overlay.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn refresh_hub_usage(
    weak: slint::Weak<AppWindow>,
    workspace: Arc<Mutex<Workspace>>,
    address: String,
) {
    std::thread::spawn(move || {
        let outcome = block_on(hub::usage_overview(&address, "1h"));
        let _ = slint::invoke_from_event_loop(move || {
            let Some(window) = weak.upgrade() else {
                return;
            };
            {
                let mut state = workspace.lock().expect("the workspace lock");
                state.hub_usage = outcome.ok();
            }
            paint_hub(&window, &workspace);
        });
    });
}

/// The five-second ledger read, only while the map is open and the hub has an address.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn tick_hub_usage(
    weak: slint::Weak<AppWindow>,
    slot: Arc<Mutex<Embedded>>,
    workspace: Arc<Mutex<Workspace>>,
) {
    let Some(window) = weak.upgrade() else {
        return;
    };
    if !window.get_hub_open() {
        return;
    }
    let address = slot.lock().expect("the address lock").address.clone();
    if address.is_empty() {
        return;
    }
    refresh_hub_usage(weak, workspace, address);
}

/// Runs one future to completion on the window's current thread.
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

#[cfg(all(test, not(any(target_os = "android", target_os = "ios"))))]
mod manage_tests {
    use super::*;

    fn hour(hour: i64, cost: i64, calls: i64, unpriced: i64) -> hub::UsageHour {
        hub::UsageHour {
            hour,
            totals: hub::UsageTotals {
                calls,
                input_tokens: 0,
                output_tokens: 0,
                cost_micros: cost,
                unpriced_calls: unpriced,
            },
        }
    }

    #[test]
    fn money_keeps_small_amounts_visible_and_rounds_cents() {
        assert_eq!(fmt_money(0), "$0.00");
        assert_eq!(fmt_money(1), "$0.000001");
        assert_eq!(fmt_money(9_999), "$0.009999");
        assert_eq!(fmt_money(10_000), "$0.01");
        assert_eq!(fmt_money(99_999), "$0.10");
        assert_eq!(fmt_money(420_000), "$0.42");
        assert_eq!(fmt_money(1_234_567), "$1.23");
    }

    #[test]
    fn preview_sizes_parse_with_bounds() {
        assert_eq!(parse_preview_size("720x800"), Some((720.0, 800.0)));
        assert_eq!(parse_preview_size("1440x900"), Some((1440.0, 900.0)));
        assert_eq!(parse_preview_size("bad"), None);
        assert_eq!(parse_preview_size("100x800"), None);
        assert_eq!(parse_preview_size("720x"), None);
    }

    #[test]
    fn tokens_read_as_a_compact_count() {
        assert_eq!(fmt_tokens(0), "0");
        assert_eq!(fmt_tokens(999), "999");
        assert_eq!(fmt_tokens(9_800), "9.8k");
        assert_eq!(fmt_tokens(14_200), "14.2k");
        assert_eq!(fmt_tokens(203_000), "203k");
        assert_eq!(fmt_tokens(999_999), "1.0M");
        assert_eq!(fmt_tokens(1_200_000), "1.2M");
    }

    #[test]
    fn range_selection_defaults_and_labels() {
        assert_eq!(manage_range_key("1h"), "1h");
        assert_eq!(manage_range_key("24h"), "24h");
        assert_eq!(manage_range_key("7d"), "7d");
        assert_eq!(manage_range_key("tomorrow"), "1h");
        assert_eq!(manage_range_label("24h"), "Last 24 hours");
        assert_eq!(manage_spend_label("7d"), "Spend · last 7 days");
        assert_eq!(manage_cost_group(1), "model");
        assert_eq!(manage_cost_group(2), "provider");
        assert_eq!(manage_cost_group(9), "agent");
    }

    #[test]
    fn an_empty_range_is_not_a_free_one_and_unpriced_is_named() {
        assert_eq!(manage_cost_text(0, 0, 0), "—");
        assert_eq!(manage_cost_text(0, 3, 3), "unpriced");
        assert_eq!(manage_cost_text(420_000, 1, 4), "$0.42");
        // A priced model that reports zero is a real zero; an unpriced one is not.
        assert_eq!(manage_cost_text(0, 0, 2), "$0.00");
        assert_eq!(manage_unpriced_note(2), "2 unpriced");
        assert_eq!(manage_unpriced_note(0), "");
    }

    #[test]
    fn spend_buckets_scale_against_the_peak_and_keep_unpriced_text() {
        let buckets = manage_buckets(
            &[
                hour(3_600, 400_000, 2, 0),
                hour(7_200, 200_000, 1, 0),
                hour(10_800, 0, 2, 2),
            ],
            "1h",
        );
        assert_eq!(buckets.len(), 3);
        assert_eq!(buckets[0].amount, "$0.40");
        assert!((buckets[0].fraction - 1.0).abs() < f32::EPSILON);
        assert_eq!(buckets[2].amount, "unpriced");
        assert_eq!(buckets[2].fraction, 0.0);
    }

    #[test]
    fn a_week_groups_hours_into_days() {
        let buckets = manage_buckets(
            &[
                hour(0, 100_000, 1, 0),
                hour(3_600, 100_000, 1, 0),
                hour(86_400, 50_000, 1, 0),
            ],
            "7d",
        );
        assert_eq!(buckets.len(), 2);
        assert_eq!(buckets[0].amount, "$0.20");
        assert_eq!(buckets[0].calls, "2 calls");
        assert_eq!(buckets[1].amount, "$0.05");
    }

    #[test]
    fn an_empty_ledger_has_no_buckets_and_no_invented_hours() {
        assert!(manage_buckets(&[], "24h").is_empty());
    }

    #[test]
    fn elapsed_is_short_enough_for_a_table() {
        assert_eq!(fmt_elapsed(0), "0s");
        assert_eq!(fmt_elapsed(42), "42s");
        assert_eq!(fmt_elapsed(78), "1m 18s");
        assert_eq!(fmt_elapsed(7_440), "2h 04m");
    }

    #[test]
    fn team_cards_show_members_bindings_invitations_and_the_spend_gate() {
        let totals = hub::UsageTotals {
            calls: 2,
            input_tokens: 200,
            output_tokens: 20,
            cost_micros: 100,
            unpriced_calls: 0,
        };
        let team = |per_person: bool, spend: Option<hub::UsageTotals>| hub::UsageTeam {
            id: "t1".to_owned(),
            name: "Lab".to_owned(),
            slug: "lab".to_owned(),
            per_person,
            members: vec![hub::UsageTeamMember {
                name: "bob".to_owned(),
                status: "active".to_owned(),
                spend,
            }],
            roles: vec!["reviewer".to_owned()],
            bindings: vec![hub::UsageTeamBinding {
                member: "bob".to_owned(),
                role: "team_owner".to_owned(),
                scope_type: "team".to_owned(),
                scope_id: "t1".to_owned(),
                scope_name: "Lab".to_owned(),
            }],
            invitations: vec![hub::UsageTeamInvitation {
                role: "reviewer".to_owned(),
                scope_type: "team".to_owned(),
                scope_id: "t1".to_owned(),
                scope_name: "Lab".to_owned(),
                email: String::new(),
                expires_at: 1_000,
                accepted: false,
                revoked: false,
            }],
        };
        let visible = manage_team_cards(
            &hub::UsageTeamRead {
                range: "24h".to_owned(),
                from: 0,
                to: 10,
                totals,
                teams: vec![team(true, Some(totals))],
            },
            500,
        );
        assert_eq!(visible.len(), 1);
        assert!(
            visible[0].members.contains("bob · active · $0.000100"),
            "{}",
            visible[0].members
        );
        assert!(
            visible[0].members.contains("2 call(s)"),
            "{}",
            visible[0].members
        );
        assert!(visible[0].bindings.contains("bob · team_owner · team Lab"));
        assert!(
            visible[0]
                .invitations
                .contains("reviewer · team Lab · link · open · 8 minutes left")
        );

        let hidden = manage_team_cards(
            &hub::UsageTeamRead {
                range: "24h".to_owned(),
                from: 0,
                to: 10,
                totals,
                teams: vec![team(false, None)],
            },
            500,
        );
        assert!(!hidden[0].members.contains('$'), "{}", hidden[0].members);
        assert!(
            hidden[0].note.contains("Aggregate only"),
            "{}",
            hidden[0].note
        );
    }
}

#[cfg(all(test, not(any(target_os = "android", target_os = "ios"))))]
mod conversation_tests {
    use super::*;

    #[test]
    fn a_conversation_has_one_name_before_and_after_the_bots_arrive() {
        // Before the bot list is read there is no selected bot, and the send path and the drawing
        // path have to agree on where that conversation lives. They did not: the reply was filed
        // under one name and looked for under another, so it was never drawn.
        let mut state = Workspace::default();
        assert_eq!(conversation_name(&state), "Aerie");

        state.bots = vec![hub::BotInfo {
            id: "bot-1".to_owned(),
            name: "Reviewer".to_owned(),
            model: String::new(),
            instructions: String::new(),
            enabled: true,
            permissions: "ask".to_owned(),
            computer: "asleep".to_owned(),
            image: String::new(),
            color: String::new(),
            workspace: String::new(),
            workspace_path: String::new(),
            network: "off".to_owned(),
            network_hosts: String::new(),
            role: String::new(),
        }];
        assert_eq!(conversation_name(&state), "Reviewer");
    }

    /// One bot, as the column needs it.
    fn bot(name: &str) -> hub::BotInfo {
        hub::BotInfo {
            id: format!("id-{name}"),
            name: name.to_owned(),
            ..hub::BotInfo::default()
        }
    }

    fn squad(
        profile_on: bool,
        squad_on: bool,
        members: &[&str],
    ) -> (hub::ProfileInfo, hub::SquadInfo) {
        let profile = hub::ProfileInfo {
            squads: profile_on,
            ..hub::ProfileInfo::default()
        };
        let squad = hub::SquadInfo {
            on: squad_on,
            id: if squad_on {
                "s1".to_owned()
            } else {
                String::new()
            },
            members: members
                .iter()
                .map(|name| hub::SquadMember {
                    name: (*name).to_owned(),
                    ..hub::SquadMember::default()
                })
                .collect(),
            ..hub::SquadInfo::default()
        };
        (profile, squad)
    }

    #[test]
    fn the_column_draws_the_selected_squads_bots_and_solo_draws_them_all() {
        let bots = vec![bot("Implementer"), bot("Verifier"), bot("Outsider")];
        let (profile, selected) = squad(true, true, &["Implementer", "Verifier"]);
        let drawn: Vec<String> = drawn_bots(bots.clone(), &profile, &selected)
            .into_iter()
            .map(|bot| bot.name)
            .collect();
        assert_eq!(drawn, vec!["Implementer", "Verifier"]);
        // Squads off is the solo product, exactly as it was: every bot.
        let (solo, hidden) = squad(false, false, &[]);
        assert_eq!(drawn_bots(bots.clone(), &solo, &hidden).len(), 3);
        // An empty squad is drawn empty rather than falling back to every bot, which would be a
        // column of bots that cannot take this squad's work.
        let (on, empty) = squad(true, true, &[]);
        assert!(drawn_bots(bots, &on, &empty).is_empty());
    }

    fn priced(name: &str, input: i64, output: i64) -> hub::FitModel {
        hub::FitModel {
            provider: "provider".to_owned(),
            model: name.to_owned(),
            input_micros_per_million: Some(input),
            output_micros_per_million: Some(output),
            estimate_micros: Some(1_500),
            quality: 7,
            capabilities: vec!["tools".to_owned()],
            ..hub::FitModel::default()
        }
    }

    #[test]
    fn a_picker_label_says_what_the_model_costs() {
        let fit = hub::ModelFit {
            models: vec![priced("big", 10_000_000, 30_000_000)],
            ..hub::ModelFit::default()
        };
        assert_eq!(
            model_label("big", Some(&fit)),
            "big · $10.00/M",
            "the label is the name and the input price, which is what a person compares"
        );
        // A model nobody priced says so rather than showing a zero, and a model missing from the
        // answer keeps its plain name: the picker is still usable before a price row exists.
        let mut unpriced = priced("mystery", 0, 0);
        unpriced.input_micros_per_million = None;
        let fit = hub::ModelFit {
            models: vec![unpriced],
            ..hub::ModelFit::default()
        };
        assert_eq!(model_label("mystery", Some(&fit)), "mystery · unpriced");
        assert_eq!(model_label("unheard-of", Some(&fit)), "unheard-of");
    }

    #[test]
    fn a_free_model_is_labelled_free_and_a_local_one_too() {
        let mut local = priced("local", 0, 0);
        local.local = true;
        let fit = hub::ModelFit {
            models: vec![local],
            ..hub::ModelFit::default()
        };
        assert_eq!(model_label("local", Some(&fit)), "local · free");
    }

    #[test]
    fn the_reason_line_says_which_router_answer_and_what_it_costs() {
        let fit = hub::ModelFit {
            chosen: Some(hub::ModelChoice {
                provider: "provider".to_owned(),
                model: "small".to_owned(),
                reason: "cheapest".to_owned(),
                estimate_micros: Some(2_000),
            }),
            ..hub::ModelFit::default()
        };
        assert_eq!(
            chosen_line(&fit),
            "Router: provider/small · cheapest · $0.0020 per call"
        );
        // A named model is drawn with its own facts, and the words say a person chose it.
        let fit = hub::ModelFit {
            models: vec![priced("big", 10_000_000, 30_000_000)],
            ..hub::ModelFit::default()
        };
        let line = model_line(&fit, "big");
        assert!(line.contains("$10.00/M in"), "{line}");
        assert!(line.contains("quality 7"), "{line}");
        assert!(line.ends_with("your choice"), "{line}");
    }

    #[test]
    fn a_suggestion_says_what_it_saves() {
        let suggestion = hub::Suggestion {
            provider: "provider".to_owned(),
            model: "small".to_owned(),
            saving_micros: Some(3_000),
            ..hub::Suggestion::default()
        };
        assert_eq!(
            suggestion_line(&suggestion),
            "Cheaper: provider/small saves $0.0030 per call"
        );
        // One side unpriced still names the model; it does not invent a saving.
        let suggestion = hub::Suggestion {
            provider: "provider".to_owned(),
            model: "small".to_owned(),
            ..hub::Suggestion::default()
        };
        assert_eq!(
            suggestion_line(&suggestion),
            "Cheaper: provider/small costs less"
        );
    }

    #[test]
    fn the_summary_speaks_the_wizards_words() {
        assert_eq!(profile_label("solo"), "Solo");
        assert_eq!(profile_label("small_team"), "Small team");
        assert_eq!(profile_label("release_squad"), "Release squad");
        assert_eq!(profile_label("custom"), "Custom");
        assert_eq!(network_label("skip"), "Not now");
        assert_eq!(
            network_label("credential"),
            "This machine's Tailscale network"
        );
        assert_eq!(team_label("join"), "Join a team with a code");
        assert_eq!(
            supervisor_label("small_team"),
            "Coordinator (the squad's supervisor)"
        );
        assert_eq!(
            supervisor_label("release_squad"),
            "Supervisor (the squad's coordinator)"
        );
        assert!(supervisor_label("solo").contains("no squad"));
        assert!(BUDGET_LABEL.contains("None yet"));
    }

    #[test]
    fn an_audit_row_becomes_a_trace_step() {
        let event = hub::AuditEvent {
            id: 7,
            action: "tool.call".to_owned(),
            detail: serde_json::json!({
                "tool": "run",
                "decision": "allowed",
                "risk": "R0",
            }),
            ..hub::AuditEvent::default()
        };
        let step = trace_step(&event).expect("a tool call is a step");
        assert_eq!(step.id, 7);
        assert_eq!(step.label, "run");
        assert_eq!(step.detail, "allowed · R0");
        assert_eq!(step.state, "done");

        let refused = hub::AuditEvent {
            id: 8,
            action: "tool.call".to_owned(),
            detail: serde_json::json!({ "tool": "run", "decision": "refused" }),
            ..hub::AuditEvent::default()
        };
        assert_eq!(
            trace_step(&refused).expect("a refusal is a step").state,
            "refused"
        );
        assert!(trace_step(&hub::AuditEvent::default()).is_none());
    }

    fn streamed_event(id: u64, kind: &str, state: &str) -> hub::TraceEvent {
        hub::TraceEvent {
            id,
            run_id: "run-1".to_owned(),
            kind: kind.to_owned(),
            ts: 1,
            actor: "Aerie".to_owned(),
            state: state.to_owned(),
            ..hub::TraceEvent::default()
        }
    }

    #[test]
    fn live_model_deltas_fill_the_answer_line_and_tools_match_the_audit_trace() {
        let mut state = Workspace {
            trace_running: true,
            trace_from_events: true,
            ..Workspace::default()
        };
        state.trace.push(TraceStep {
            id: 0,
            label: "You".to_owned(),
            detail: "say hello".to_owned(),
            state: "done".to_owned(),
        });
        state.trace.push(TraceStep {
            id: 0,
            label: "Aerie".to_owned(),
            detail: "working".to_owned(),
            state: "live".to_owned(),
        });
        let workspace = Arc::new(Mutex::new(state));
        let mut tool_started = streamed_event(5, "tool.started", "running");
        tool_started.tool = "read_file".to_owned();
        tool_started.action = "notes.txt".to_owned();
        let mut tool_finished = streamed_event(6, "tool.finished", "done");
        tool_finished.tool = "read_file".to_owned();
        tool_finished.action = "notes.txt".to_owned();
        tool_finished.decision = "allowed".to_owned();
        tool_finished.risk = "R0".to_owned();
        let mut first = streamed_event(3, "model.delta", "running");
        first.text = "Hel".to_owned();
        let mut second = streamed_event(4, "model.delta", "running");
        second.text = "lo".to_owned();
        let page = hub::TracePage {
            events: vec![
                streamed_event(1, "run.started", "running"),
                streamed_event(2, "model.asked", "running"),
                first,
                second,
                tool_started,
                tool_finished,
                streamed_event(7, "run.finished", "done"),
            ],
            run_id: Some("run-1".to_owned()),
            truncated: false,
        };
        assert!(apply_live_trace_page(&workspace, page));
        let state = workspace.lock().expect("the workspace lock");
        assert_eq!(state.trace_events.len(), 7);
        assert_eq!(state.trace.len(), 3);
        assert_eq!(state.trace[0].label, "You");
        assert_eq!(state.trace[1].label, "Aerie");
        assert_eq!(state.trace[1].detail, "Hello");
        assert_eq!(state.trace[1].state, "done");
        assert_eq!(state.trace[2].label, "read_file");
        assert_eq!(state.trace[2].detail, "allowed · R0");
        assert_eq!(state.trace[2].state, "done");

        // The audit fallback and the typed trace draw a tool row the same way.
        let audit = hub::AuditEvent {
            id: 9,
            action: "tool.call".to_owned(),
            detail: serde_json::json!({
                "tool": "run",
                "decision": "refused",
                "risk": "R1",
            }),
            ..hub::AuditEvent::default()
        };
        let from_audit = trace_step(&audit).expect("a tool call");
        let mut from_trace = streamed_event(9, "tool.finished", "blocked");
        from_trace.tool = "run".to_owned();
        from_trace.decision = "refused".to_owned();
        from_trace.risk = "R1".to_owned();
        let from_trace = trace_step_from_event(&from_trace).expect("a tool event");
        assert_eq!(from_audit.label, from_trace.label);
        assert_eq!(from_audit.detail, from_trace.detail);
        assert_eq!(from_audit.state, from_trace.state);

        // Replay steps through the stored event list up to the cursor, with no network.
        let steps = replay_steps(&state.trace_events, 3);
        assert_eq!(steps.len(), 4);
        assert_eq!(steps[0].detail, "run started");
        assert_eq!(steps[2].detail, "Hel");
        let all = replay_steps(&state.trace_events, 99);
        assert_eq!(all.len(), 7);
        assert_eq!(all[4].label, "read_file");
        assert_eq!(all[6].state, "done");
    }

    #[test]
    fn a_stored_run_row_names_the_actor_state_and_count_and_replays_read_only() {
        let run = hub::TraceRun {
            run_id: "run-old".to_owned(),
            actor: "Builder".to_owned(),
            first_ts: 100,
            last_ts: 160,
            state: "done".to_owned(),
            event_count: 4,
        };
        let row = trace_run_row(&run, 220);
        assert_eq!(row.id, "run-old");
        assert!(row.title.contains("Builder"), "{}", row.title);
        assert!(row.title.contains("done"), "{}", row.title);
        assert!(row.detail.contains("4 events"), "{}", row.detail);
        assert!(row.detail.contains("1m ago"), "{}", row.detail);

        // A chosen stored run supplies the replay event list; the last session run's list stays
        // untouched so closing replay returns to it.
        let mut state = Workspace {
            trace_events: vec![streamed_event(8, "run.started", "running")],
            trace_replay_events: vec![
                streamed_event(1, "run.started", "running"),
                streamed_event(2, "run.finished", "done"),
            ],
            trace_replay: Some(1),
            ..Workspace::default()
        };
        let steps = replay_steps(&state.trace_replay_events, 1);
        assert_eq!(steps.len(), 2);
        assert_eq!(steps[0].detail, "run started");
        assert_eq!(steps[1].state, "done");
        state.trace_replay = None;
        state.trace_replay_events.clear();
        assert_eq!(state.trace_events.len(), 1);
        assert_eq!(state.trace_events[0].id, 8);
    }

    #[test]
    fn hub_view_exits_keep_inspection_separate_from_chat() {
        i_slint_backend_testing::init_no_event_loop();
        let window = AppWindow::new().unwrap();
        let mut state = Workspace {
            bots: vec![bot("Planner"), bot("Builder")],
            ..Workspace::default()
        };
        for name in ["Planner", "Builder"] {
            state.histories.insert(
                history_key(&state, name),
                vec![hub::ChatMessage {
                    role: "user",
                    content: format!("for {name}"),
                    sender: String::new(),
                    thread_id: String::new(),
                    created_at: 1,
                }],
            );
        }
        let workspace = Arc::new(Mutex::new(state));
        let slot = Arc::new(Mutex::new(Embedded::default()));
        let _timer = wire_hub(&window, &slot, &workspace);
        paint_chat(&window, &workspace);
        window.set_chat_prompt("pending".into());
        for open in [false, true] {
            workspace.lock().unwrap().hub.open = true;
            window.set_hub_open(true);
            paint_hub(&window, &workspace);
            let index = window
                .get_hub_nodes()
                .iter()
                .position(|node| node.bot_index == 1)
                .unwrap();
            window.invoke_hub_pick(i32::try_from(index).unwrap());
            assert_eq!(workspace.lock().unwrap().selected, 0);
            if open {
                window.invoke_hub_open_conversation();
            } else {
                window.invoke_hub_close();
            }
            let expected = if open { "for Builder" } else { "for Planner" };
            assert_eq!(workspace.lock().unwrap().selected, usize::from(open));
            assert!(
                window
                    .get_chat_rows()
                    .iter()
                    .any(|row| row.text.as_str() == expected)
            );
            assert_eq!(
                window.get_chat_prompt().as_str(),
                if open { "" } else { "pending" }
            );
        }
        workspace.lock().unwrap().selected = 0;
        paint_chat(&window, &workspace);
        assert_eq!(window.get_chat_prompt().as_str(), "pending");
    }

    #[test]
    fn a_hub_bot_metric_is_context_cost_and_elapsed() {
        let mut node = hub_view::NodeData {
            kind: "bot".to_owned(),
            context_tokens: 14_200,
            cost_micros: 30_000,
            elapsed_seconds: 42,
            ..hub_view::NodeData::default()
        };
        assert_eq!(hub_metric(&node), "ctx 14.2k · $0.03 · 42s");
        node.context_tokens = 0;
        node.estimated = true;
        node.cost_micros = 0;
        node.cost_hourly = false;
        assert_eq!(hub_metric(&node), "unpriced · 42s");
        node.elapsed_seconds = 0;
        node.cost_hourly = true;
        assert_eq!(hub_metric(&node), "unpriced/h");
        assert_eq!(hub_metric(&hub_view::NodeData::default()), "");
    }

    #[test]
    fn a_stopped_turn_is_not_a_failure_and_not_a_reply() {
        // The rule the send handler follows: only a stop keeps the prompt in the transcript, and
        // only a stop declines to drain the queue. A refusal still removes the question it never
        // answered.
        let stopped: std::result::Result<hub::Reply, aerie_core::AerieError> = Err(
            aerie_core::AerieError::Cancelled("the turn was stopped".to_owned()),
        );
        assert_eq!(turn_end(&stopped), TurnEnd::Stopped);

        let refused: std::result::Result<hub::Reply, aerie_core::AerieError> =
            Err(aerie_core::AerieError::PolicyDenied("no".to_owned()));
        assert_eq!(turn_end(&refused), TurnEnd::Failed);

        let answered = Ok(hub::Reply {
            content: "done".to_owned(),
            calls: Vec::new(),
            collaboration: None,
        });
        assert_eq!(turn_end(&answered), TurnEnd::Replied);
    }
}

#[cfg(all(test, not(any(target_os = "android", target_os = "ios"))))]
mod usability_tests {
    use super::*;

    #[test]
    fn folder_offer_preserves_the_draft_and_never_grants_from_text() {
        i_slint_backend_testing::init_no_event_loop();
        let window = AppWindow::new().unwrap();
        let draft = "Please review ~/code/project";
        window.set_tools_status("Local tools connected".into());
        window.set_chat_prompt(draft.into());
        window.set_permissions_full(true);
        assert!(!offer_folder(&window, "Different ~/path"));
        assert!(offer_folder(&window, draft));
        assert!(window.get_tools_open());
        assert_eq!(window.get_folder_input(), "~/code/project");
        assert_eq!(window.get_chat_prompt(), draft);
        assert_eq!(window.get_shared_folder(), "");
        window.set_tools_open(false);
        assert!(!offer_folder(&window, draft));
        window.set_shared_folder("/example/project".into());
        assert!(waiting_for_project(&window));
        assert_eq!(window.get_chat_prompt(), draft);
        window.set_tools_ready(true);
        assert!(!waiting_for_project(&window));
    }

    #[test]
    fn the_footer_summary_is_friendly_and_the_detail_carries_the_loopback_facts() {
        assert_eq!(
            status_summary(true, false),
            "Hub needs setup · no owner yet"
        );
        assert_eq!(
            status_summary(false, false),
            "Hub needs setup · no owner yet"
        );
        assert_eq!(status_summary(false, true), "Hub healthy · owner created");

        let detail = status_detail("127.0.0.1:7090", "platform store", Path::new("/var/aerie"));
        assert!(detail.contains("127.0.0.1:7090"), "{detail}");
        assert!(detail.contains("platform store"), "{detail}");
        assert!(detail.contains("/var/aerie"), "{detail}");
    }

    #[test]
    fn a_thread_links_only_to_a_bot_the_window_knows() {
        let bots = vec!["Planner".to_owned(), "Builder".to_owned()];
        let participants = vec!["Planner".to_owned(), "Builder".to_owned()];
        assert_eq!(
            thread_bot(&participants, &bots, "Planner"),
            "Planner",
            "the selected bot wins when it is a participant"
        );
        assert_eq!(thread_bot(&participants, &bots, "Other"), "Planner");
        assert_eq!(
            thread_bot(
                &[
                    "stranger".to_owned(),
                    aerie_store::mailbox::HUMAN.to_owned()
                ],
                &bots,
                "Planner"
            ),
            "",
            "a thread with no known bot participant draws no link"
        );
    }

    #[test]
    fn squad_and_bot_roles_are_words_and_follow_the_selected_squad() {
        let mut workspace = Workspace {
            bots: vec![
                hub::BotInfo {
                    name: "Coordinator".to_owned(),
                    role: "coordinator".to_owned(),
                    ..hub::BotInfo::default()
                },
                hub::BotInfo {
                    name: "Verifier".to_owned(),
                    role: "reviewer".to_owned(),
                    ..hub::BotInfo::default()
                },
            ],
            ..Workspace::default()
        };
        workspace.squad.on = true;
        workspace.squad.name = "Release squad".to_owned();
        workspace.squad.members = vec![
            hub::SquadMember {
                name: "Coordinator".to_owned(),
                role: "coordinator".to_owned(),
                supervisor: true,
                ..hub::SquadMember::default()
            },
            hub::SquadMember {
                name: "Verifier".to_owned(),
                role: "auditor".to_owned(),
                supervisor: false,
                ..hub::SquadMember::default()
            },
        ];
        assert_eq!(role_for_bot(&workspace, "Coordinator"), "coordinator");
        assert_eq!(
            role_for_bot(&workspace, "Verifier"),
            "auditor",
            "the selected squad's role label wins"
        );
        assert_eq!(role_for_bot(&workspace, "Missing"), "");
        assert!(supervisor_for_bot(&workspace, "Coordinator"));
        assert!(!supervisor_for_bot(&workspace, "Verifier"));
    }

    #[test]
    fn a_thread_review_line_counts_real_messages_handoffs_and_decisions() {
        let mut rows = vec![
            hub::MessageInfo {
                message_id: "m-1".to_owned(),
                thread_id: "t-1".to_owned(),
                from: "Planner".to_owned(),
                to: "Builder".to_owned(),
                kind: "handoff".to_owned(),
                origin: "bot".to_owned(),
                body: "take the build".to_owned(),
                created_at: 1,
                ..hub::MessageInfo::default()
            },
            hub::MessageInfo {
                message_id: "m-2".to_owned(),
                thread_id: "t-1".to_owned(),
                from: "Builder".to_owned(),
                to: aerie_store::mailbox::HUMAN.to_owned(),
                kind: "escalation".to_owned(),
                origin: "bot".to_owned(),
                body: "which branch?".to_owned(),
                created_at: 2,
                ..hub::MessageInfo::default()
            },
        ];
        let group = thread::groups(&rows).remove(0);
        assert_eq!(
            thread_review_line(&group),
            "Full history · 2 messages · 1 handoff · 1 needs decision"
        );
        rows.truncate(1);
        let folded = thread::groups(&rows).remove(0);
        assert_eq!(
            thread_review_line(&folded),
            "Full history · 1 message · 1 handoff"
        );
        let mut plain = rows;
        plain[0].kind = "inform".to_owned();
        let quiet = thread::groups(&plain).remove(0);
        assert_eq!(thread_review_line(&quiet), "Full history · 1 message");
    }

    #[test]
    fn a_transcript_open_thread_needs_a_real_bot_and_mailbox_thread() {
        let bots = vec!["Aerie".to_owned(), "Reviewer".to_owned()];
        let mailbox = vec![hub::MessageInfo {
            message_id: "m-1".to_owned(),
            thread_id: "thread-7".to_owned(),
            from: "Reviewer".to_owned(),
            to: "Builder".to_owned(),
            kind: "request".to_owned(),
            priority: "normal".to_owned(),
            origin: "bot".to_owned(),
            body: "look".to_owned(),
            reply_to: String::new(),
            via: String::new(),
            visibility: "private".to_owned(),
            created_at: 1,
            delivered_at: 0,
            read_at: 0,
        }];
        assert_eq!(
            open_bot_thread_target("Reviewer", "thread-7", &bots, &mailbox),
            Some(("Reviewer".to_owned(), "thread-7".to_owned()))
        );
        assert_eq!(
            open_bot_thread_target("", "thread-7", &bots, &mailbox),
            None,
            "an old row with no sender draws no action"
        );
        assert_eq!(
            open_bot_thread_target("Reviewer", "", &bots, &mailbox),
            None,
            "an old row with no thread draws no action"
        );
        assert_eq!(
            open_bot_thread_target("Stranger", "thread-7", &bots, &mailbox),
            None,
            "a sender that is not a window bot draws no action"
        );
        assert_eq!(
            open_bot_thread_target("Aerie", "thread-7", &bots, &mailbox),
            None,
            "a thread the sender is not in draws no action"
        );

        let workspace = Workspace {
            mailbox,
            mailbox_thread: "thread-7".to_owned(),
            ..Workspace::default()
        };
        assert_eq!(mailbox_thread_for_bot(&workspace, "Reviewer"), "thread-7");
        assert_eq!(
            mailbox_thread_for_bot(&workspace, "Other"),
            "",
            "a bot outside the active thread carries no thread id"
        );
    }

    #[test]
    fn thread_history_replacement_keeps_other_threads_and_bot_to_bot_rows() {
        let mut mailbox = vec![
            hub::MessageInfo {
                message_id: "old".to_owned(),
                thread_id: "t-1".to_owned(),
                from: "Planner".to_owned(),
                to: "Builder".to_owned(),
                kind: "request".to_owned(),
                origin: "bot".to_owned(),
                body: "old row".to_owned(),
                ..hub::MessageInfo::default()
            },
            hub::MessageInfo {
                message_id: "other".to_owned(),
                thread_id: "t-2".to_owned(),
                from: "Aerie".to_owned(),
                to: aerie_store::mailbox::HUMAN.to_owned(),
                kind: "inform".to_owned(),
                origin: "bot".to_owned(),
                body: "another thread".to_owned(),
                ..hub::MessageInfo::default()
            },
        ];
        let history = vec![
            hub::MessageInfo {
                message_id: "m-1".to_owned(),
                thread_id: "t-1".to_owned(),
                from: "Planner".to_owned(),
                to: "Builder".to_owned(),
                kind: "handoff".to_owned(),
                origin: "bot".to_owned(),
                body: "first".to_owned(),
                via: String::new(),
                delivered_at: 10,
                read_at: 11,
                ..hub::MessageInfo::default()
            },
            hub::MessageInfo {
                message_id: "m-2".to_owned(),
                thread_id: "t-1".to_owned(),
                from: "Builder".to_owned(),
                to: "Planner".to_owned(),
                kind: "response".to_owned(),
                origin: "bot".to_owned(),
                body: "second".to_owned(),
                via: "Supervisor".to_owned(),
                delivered_at: 12,
                ..hub::MessageInfo::default()
            },
        ];
        merge_thread_history(&mut mailbox, "t-1", history);
        assert_eq!(
            mailbox
                .iter()
                .filter(|message| message.thread_id == "t-1")
                .count(),
            2,
            "the old row was replaced by the complete thread"
        );
        assert!(
            mailbox.iter().any(|message| message.message_id == "other"),
            "another thread was not touched"
        );
        let bot = mailbox
            .iter()
            .find(|message| message.message_id == "m-2")
            .unwrap();
        assert_eq!(bot.via, "Supervisor");
        assert_eq!(bot.state(), "delivered");
        assert_eq!(
            mailbox
                .iter()
                .find(|message| message.message_id == "m-1")
                .unwrap()
                .state(),
            "read"
        );
    }

    #[test]
    fn a_message_action_reads_the_said_message_and_refuses_tool_metadata() {
        let mut workspace = Workspace::default();
        workspace.bots.push(hub::BotInfo {
            name: "Aerie".to_owned(),
            ..hub::BotInfo::default()
        });
        workspace.histories.insert(
            conversation::key("Aerie", None),
            vec![
                hub::ChatMessage {
                    role: "user",
                    content: "hello".to_owned(),
                    sender: String::new(),
                    thread_id: String::new(),
                    created_at: 0,
                },
                hub::ChatMessage {
                    role: transcript::CALL_ROLE,
                    content: transcript::encode(&transcript::Step {
                        tool: "run".to_owned(),
                        action: "ls".to_owned(),
                        decision: "allowed".to_owned(),
                    }),
                    sender: String::new(),
                    thread_id: String::new(),
                    created_at: 0,
                },
                hub::ChatMessage {
                    role: "assistant",
                    content: "hi".to_owned(),
                    sender: "Aerie".to_owned(),
                    thread_id: String::new(),
                    created_at: 0,
                },
            ],
        );
        let workspace = Arc::new(Mutex::new(workspace));
        assert_eq!(chat_message_text(&workspace, 0).as_deref(), Some("hello"));
        assert_eq!(chat_message_text(&workspace, 2).as_deref(), Some("hi"));
        assert!(chat_message_text(&workspace, 1).is_none());
        assert!(chat_message_text(&workspace, -1).is_none());
    }

    #[test]
    fn settings_search_filters_real_fields_and_jumps_to_the_group() {
        assert!(settings_search("   ").is_empty());
        assert!(settings_search("no such setting").is_empty());

        let provider = settings_search("fetch models");
        assert!(!provider.is_empty());
        assert!(provider.iter().all(|result| result.section == 0));
        assert!(
            provider[0].title.contains("Models"),
            "the result names the goal group: {:?}",
            provider[0].title
        );

        let budget = settings_search("budget");
        assert!(!budget.is_empty());
        assert!(
            budget.iter().any(|result| result.section == 3),
            "budget belongs to Security: {budget:?}"
        );
        let teams = settings_search("tailscale");
        assert!(teams.iter().any(|result| result.section == 2));
        let advanced = settings_search("broadcast");
        assert!(advanced.iter().any(|result| result.section == 4));
    }

    #[test]
    fn provider_cards_and_prices_speak_local_and_never_invent_zero() {
        let local = provider_preset_row("Ollama", "http://127.0.0.1:11434/v1", false);
        assert!(local.detail.contains("no internet"), "{}", local.detail);
        assert!(local.detail.contains("no key"), "{}", local.detail);
        let remote = provider_preset_row("OpenAI", "https://api.openai.com/v1", true);
        assert!(
            remote.detail.contains("needs an API key"),
            "{}",
            remote.detail
        );

        assert_eq!(
            model_price_text(None, None, false, 0, false),
            "price not published"
        );
        assert_eq!(
            model_price_text(None, None, false, 0, true),
            "local · no API cost"
        );
        assert_eq!(model_price_text(Some(0), Some(0), true, 0, false), "free");
        let priced = model_price_text(Some(60_000), Some(360_000), false, 10, false);
        assert!(priced.contains("$0.06/M"), "{priced}");
        assert!(priced.contains("$0.36/M"), "{priced}");
        assert!(priced.contains("10% off"), "{priced}");
    }

    #[test]
    fn discovered_and_saved_models_are_selectable_rows_with_prices() {
        let discovered = hub::DiscoveredModels {
            models: vec!["qwen4-35b".to_owned(), "plain".to_owned()],
            details: vec![
                hub::DiscoveredModelInfo {
                    id: "qwen4-35b".to_owned(),
                    input_micros_per_million: Some(60_000),
                    output_micros_per_million: Some(360_000),
                    discount_percent: 0,
                    free: false,
                    capabilities: vec!["tools".to_owned()],
                },
                hub::DiscoveredModelInfo {
                    id: "plain".to_owned(),
                    ..hub::DiscoveredModelInfo::default()
                },
            ],
        };
        let rows = discovered_model_rows(&discovered, "https://example.test/v1", "qwen4-35b");
        assert_eq!(rows.len(), 2);
        assert!(rows[0].selected);
        assert!(rows[0].detail.contains("$0.06/M"), "{}", rows[0].detail);
        assert!(rows[0].detail.contains("tools"), "{}", rows[0].detail);
        assert_eq!(rows[1].detail.as_str(), "price not published");

        let provider = hub::ProviderInfo {
            name: "local".to_owned(),
            base_url: "http://127.0.0.1:8000/v1".to_owned(),
            models: vec!["small".to_owned()],
            prices: vec![hub::ModelPriceInfo {
                model: "small".to_owned(),
                input_micros_per_million: 0,
                output_micros_per_million: 0,
                discount_percent: 0,
                free: true,
            }],
            ..hub::ProviderInfo::default()
        };
        let saved = saved_model_rows(&provider);
        assert_eq!(saved.len(), 1);
        assert!(saved[0].selected, "the single saved model is the default");
        assert_eq!(saved[0].detail.as_str(), "free");
    }

    #[test]
    fn team_csv_quotes_fields_and_leaves_hidden_spend_empty() {
        assert_eq!(csv_field("plain"), "plain");
        assert_eq!(csv_field("a, b"), "\"a, b\"");
        assert_eq!(csv_field("say \"hi\""), "\"say \"\"hi\"\"\"");
        assert_eq!(csv_field("two\nlines"), "\"two\nlines\"");

        let spend = hub::UsageTotals {
            calls: 3,
            input_tokens: 100,
            output_tokens: 40,
            cost_micros: 12_000,
            unpriced_calls: 1,
        };
        let read = hub::UsageTeamRead {
            range: "24h".to_owned(),
            totals: spend,
            teams: vec![
                hub::UsageTeam {
                    id: "team-1".to_owned(),
                    name: "Release, \"squad\"".to_owned(),
                    slug: "release".to_owned(),
                    per_person: true,
                    members: vec![
                        hub::UsageTeamMember {
                            name: "ada".to_owned(),
                            status: "active".to_owned(),
                            spend: Some(spend),
                        },
                        hub::UsageTeamMember {
                            name: "bob".to_owned(),
                            status: "invited".to_owned(),
                            spend: None,
                        },
                    ],
                    bindings: vec![hub::UsageTeamBinding {
                        member: "ada".to_owned(),
                        role: "reviewer".to_owned(),
                        scope_type: "project".to_owned(),
                        scope_id: "p-1".to_owned(),
                        scope_name: "release".to_owned(),
                    }],
                    invitations: vec![hub::UsageTeamInvitation {
                        role: "contributor".to_owned(),
                        scope_type: "team".to_owned(),
                        scope_id: "team-1".to_owned(),
                        scope_name: "Release".to_owned(),
                        email: String::new(),
                        expires_at: 500,
                        accepted: false,
                        revoked: false,
                    }],
                    ..hub::UsageTeam::default()
                },
                hub::UsageTeam {
                    id: "team-2".to_owned(),
                    name: "Hidden".to_owned(),
                    slug: "hidden".to_owned(),
                    per_person: false,
                    members: vec![hub::UsageTeamMember {
                        name: "eve".to_owned(),
                        status: "active".to_owned(),
                        spend: Some(spend),
                    }],
                    ..hub::UsageTeam::default()
                },
            ],
            ..hub::UsageTeamRead::default()
        };
        let csv = team_csv(&read, 200);
        let lines = csv.lines().collect::<Vec<_>>();
        assert!(lines[0].starts_with("team_id,team_name,"));
        assert!(
            lines[1].contains("\"Release, \"\"squad\"\"\""),
            "team name is quoted: {}",
            lines[1]
        );

        let ada = lines
            .iter()
            .find(|line| line.contains(",member,ada,active,"))
            .expect("ada member row");
        assert!(ada.contains(",3,100,40,140,12000,1,"), "{ada}");
        let bob = lines
            .iter()
            .find(|line| line.contains(",member,bob,invited,"))
            .expect("bob member row");
        assert!(
            bob.matches(",,").count() >= 5,
            "no invented spend for bob: {bob}"
        );
        // The hidden team still lists its member but never carries per-person numbers.
        let eve = lines
            .iter()
            .find(|line| line.contains("team-2") && line.contains(",member,eve,"))
            .expect("eve member row");
        assert!(eve.contains(",false,member,eve,active,"), "{eve}");
        assert!(!eve.contains("12000"), "hidden spend leaked: {eve}");
        // Invitations render their derived state, not only the stored booleans.
        let invitation = lines
            .iter()
            .find(|line| line.contains(",invitation,link,"))
            .expect("invitation row");
        assert!(invitation.contains(",link,open,500"), "{invitation}");
        assert!(
            lines
                .iter()
                .any(|line| line.contains(",binding,ada,,reviewer,project,release,"))
        );
    }

    #[test]
    fn a_populated_team_read_from_the_hub_becomes_csv_rows() {
        // The hub's Team view shape, including a visible member spend, a hidden team, a binding,
        // an invitation, and a refused member row, reaches the CSV with the same rows.
        let read = hub::usage_team_of(
            &serde_json::json!({
                "range": "24h",
                "totals": {"calls": 2, "input_tokens": 10, "output_tokens": 5, "cost_micros": 20, "unpriced_calls": 0},
                "teams": [{
                    "id": "team-1",
                    "name": "Lab, \"Crew\"",
                    "slug": "lab-crew",
                    "per_person": true,
                    "members": [
                        {"name": "ada", "status": "active", "spend": {"calls": 2, "input_tokens": 10, "output_tokens": 5, "cost_micros": 20, "unpriced_calls": 0}},
                        {"name": "bob", "status": "refused"}
                    ],
                    "bindings": [{"member": "ada", "role": "reviewer", "scope_type": "team", "scope_name": "Lab Crew"}],
                    "invitations": [{"role": "contributor", "scope_type": "team", "scope_id": "team-1", "scope_name": "Lab Crew", "email": "", "expires_at": 500, "accepted": false, "revoked": false}]
                }]
            }),
            "24h",
        );
        let csv = team_csv(&read, 200);
        let lines = csv.lines().collect::<Vec<_>>();
        assert!(lines[0].starts_with("team_id,team_name,"));
        assert_eq!(
            lines.len(),
            6,
            "header, team, 2 members, binding, invitation"
        );
        assert!(
            lines
                .iter()
                .any(|line| line.contains("\"Lab, \"\"Crew\"\"\""))
        );
        assert!(
            lines
                .iter()
                .any(|line| line.contains(",member,ada,active,")
                    && line.contains(",2,10,5,15,20,0,"))
        );
        assert!(
            lines
                .iter()
                .any(|line| line.contains(",member,bob,refused,") && !line.contains(",20,"))
        );
        assert!(
            lines
                .iter()
                .any(|line| line.contains(",binding,ada,,reviewer,team,Lab Crew,"))
        );
        assert!(
            lines.iter().any(|line| {
                line.contains(",invitation,link,") && line.contains(",link,open,500")
            })
        );
    }

    #[test]
    fn provider_presets_put_local_endpoints_before_hosted_ones() {
        let rows = store_preset_rows();
        let names: Vec<&str> = rows.iter().map(|row| row.name.as_str()).collect();
        assert_eq!(names.first().copied(), Some("Ollama"), "{names:?}");
        assert_eq!(names.get(1).copied(), Some("vLLM"), "{names:?}");
        assert_eq!(names.last().copied(), Some("Custom"), "{names:?}");
        assert!(rows[0].detail.contains("Local"), "{}", rows[0].detail);
    }

    #[test]
    fn byte_sizes_and_flag_parsing_are_readable() {
        assert_eq!(format_bytes(0), "0 B");
        assert_eq!(format_bytes(1023), "1023 B");
        assert_eq!(format_bytes(1536), "1.5 KB");
        assert_eq!(format_bytes(2 * 1024 * 1024), "2.0 MB");
        assert_eq!(parse_bool_flag(" true "), Some(true));
        assert_eq!(parse_bool_flag("OFF"), Some(false));
        assert_eq!(parse_bool_flag("false"), Some(false));
        assert_eq!(parse_bool_flag("maybe"), None);
    }

    #[test]
    fn every_platform_reduced_motion_answer_is_read_as_words() {
        assert_eq!(reduced_from_animations_flag("true"), Some(false));
        assert_eq!(reduced_from_animations_flag("false"), Some(true));
        assert_eq!(reduced_from_animations_flag("garbage"), None);
        assert_eq!(reduced_from_kde_factor("0"), Some(true));
        assert_eq!(reduced_from_kde_factor("0.0"), Some(true));
        assert_eq!(reduced_from_kde_factor("1"), Some(false));
        assert_eq!(reduced_from_kde_factor("fast"), None);
        assert_eq!(reduced_from_macos_flag("1"), Some(true));
        assert_eq!(reduced_from_macos_flag("0"), Some(false));
        assert_eq!(
            reduced_from_windows_minanimate(
                "\r\nHKEY_CURRENT_USER\\Control Panel\\Desktop\\WindowMetrics\r\n    MinAnimate    REG_SZ    0\r\n"
            ),
            Some(true)
        );
        assert_eq!(
            reduced_from_windows_minanimate("MinAnimate    REG_SZ    1"),
            Some(false)
        );
        assert_eq!(reduced_from_windows_minanimate("another value"), None);
    }
}

#[cfg(all(test, not(any(target_os = "android", target_os = "ios"))))]
mod local_setup_tests {
    use super::*;
    #[test]
    fn quick_setup_checks_identity_and_preserves_an_offline_choice() {
        i_slint_backend_testing::init_no_event_loop();
        let w = AppWindow::new().unwrap();
        let slot = Arc::new(Mutex::new(Embedded::default()));
        w.set_local_setup(true);
        w.set_setup_owner(" ".into());
        wizard_advance(&w, &slot);
        assert_eq!(w.get_wizard_step(), 0);
        w.set_setup_owner("owner".into());
        wizard_advance(&w, &slot);
        assert_eq!(w.get_wizard_step(), 3);
        setup_skip(w.as_weak(), &slot);
        assert_eq!(w.get_wizard_step(), 6);
        assert_eq!(w.get_setup_provider_mode(), "none");
        assert_eq!(w.get_setup_network_mode(), "skip");
        assert_eq!(w.get_setup_team_mode(), "skip");
        setup_back(w.as_weak());
        assert_eq!(w.get_wizard_step(), 3);
        setup_back(w.as_weak());
        assert_eq!(w.get_wizard_step(), 0);
    }
}
