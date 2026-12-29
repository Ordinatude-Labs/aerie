//! Read-only state for the Hub inspector. Never reuse chat selection or its replay cursor.
use super::{AppWindow, Embedded, Workspace, block_on, hub, hub_view, paint_hub};
use slint::{ComponentHandle as _, Model as _};
use std::sync::{Arc, Mutex};

#[derive(Clone, Debug, Default)]
pub(super) struct Dashboard {
    pub roster: Option<Vec<hub::BotInfo>>,
    pub scope: Option<hub::SquadInfo>,
    pub runs: Vec<hub::TraceRun>,
    pub events: Vec<hub::TraceEvent>,
    pub cursor: usize,
    pub feed: Vec<hub::TraceEvent>,
    pub waiting: Vec<String>,
    stale: bool,
    request: u64,
    pub follow: bool,
    pub notice: String,
    pub fullscreen: Option<bool>,
}

fn matches(bot: &hub::BotInfo, actor: &str) -> bool {
    !actor.is_empty() && (bot.id == actor || bot.name == actor)
}

fn phase(event: &hub::TraceEvent) -> &'static str {
    match event.kind.as_str() {
        "run.failed" => "failed",
        "run.cancelled" => "cancelled",
        "run.finished" => "done",
        "tool.started" => "executing",
        "tool.finished" if event.decision == "refused" || event.state == "blocked" => "blocked",
        "model.asked" | "model.delta" => "thinking",
        _ => "running",
    }
}

fn describe(event: &hub::TraceEvent) -> String {
    let mut label = format!("{} · {} · {}", event.actor, event.kind, phase(event));
    if !event.tool.is_empty() {
        label.push_str(&format!(" · {}", event.tool));
    }
    if !event.decision.is_empty() {
        label.push_str(&format!(" · {}", event.decision));
    }
    label
}

impl Dashboard {
    pub fn visible(&self, bot: &hub::BotInfo) -> bool {
        self.scope.as_ref().is_none_or(|s| {
            s.members
                .iter()
                .any(|m| matches(bot, &m.id) || (m.id.is_empty() && matches(bot, &m.name)))
        })
    }

    pub fn replay(&self) -> Option<&hub::TraceEvent> {
        self.events.get(self.cursor)
    }

    fn latest(&self, bot: &hub::BotInfo) -> Option<&hub::TraceEvent> {
        if self.replay().is_some() {
            return self.events[..=self.cursor]
                .iter()
                .rev()
                .find(|e| matches(bot, &e.actor));
        }
        self.feed.iter().rev().find(|e| matches(bot, &e.actor))
    }

    pub fn decorate(&self, node: &mut hub_view::NodeData, bot: &hub::BotInfo) {
        let replay = self.replay().is_some();
        let event = self.latest(bot);
        if replay {
            node.detail.clear();
            node.command.clear();
            node.command_detail.clear();
            node.previous.clear();
            node.previous_detail.clear();
            node.has_command = false;
            node.calls = 0;
            node.model.clear();
            for e in self
                .events
                .iter()
                .take(self.cursor + 1)
                .filter(|e| matches(bot, &e.actor))
            {
                if e.kind == "tool.started" {
                    node.calls += 1;
                    node.previous = std::mem::take(&mut node.command);
                    node.previous_detail = std::mem::take(&mut node.command_detail);
                }
                if e.kind.starts_with("tool.") {
                    node.command = if e.action.is_empty() {
                        e.tool.clone()
                    } else {
                        e.action.clone()
                    };
                    node.command_detail = format!("{} · {}", e.tool, phase(e));
                    node.has_command = true;
                }
            }
            node.detail = event.map(describe).unwrap_or_default();
        } else if let Some(e) = event.filter(|e| e.kind.starts_with("tool.")) {
            node.command = if e.action.is_empty() {
                e.tool.clone()
            } else {
                e.action.clone()
            };
            node.command_detail = format!(
                "{} · {}",
                e.tool,
                if e.decision.is_empty() {
                    phase(e)
                } else {
                    &e.decision
                }
            );
            node.has_command = true;
        }
        let state = if replay {
            event.map_or("—", phase)
        } else if !bot.enabled {
            "disabled"
        } else if self.waiting.iter().any(|a| matches(bot, a)) {
            "needs approval"
        } else if let Some(e) =
            event.filter(|e| !matches!(e.kind.as_str(), "run.finished" | "run.cancelled"))
        {
            phase(e)
        } else if node.state.starts_with("running")
            || node.context_tokens > 0
            || node.elapsed_seconds > 0
        {
            "running"
        } else if node.state.starts_with("run unknown") {
            "run unknown"
        } else {
            "idle"
        };
        node.state = state.into();
        if !replay && !bot.computer.is_empty() {
            node.role = format!("{} · computer {}", node.role, bot.computer);
        }
    }

    pub fn active_actor(&self) -> Option<&str> {
        self.replay()
            .map(|e| e.actor.as_str())
            .or_else(|| self.waiting.first().map(String::as_str))
            .or_else(|| self.feed.last().map(|e| e.actor.as_str()))
    }

    pub fn label(&self) -> String {
        if !self.notice.is_empty() {
            return self.notice.clone();
        }
        if let Some(event) = self.replay() {
            let elapsed = event.ts.saturating_sub(self.events[0].ts).max(0);
            return format!(
                "Replay · {}/{} · +{}s · {}",
                self.cursor + 1,
                self.events.len(),
                elapsed,
                describe(event)
            );
        }
        if self.stale {
            return format!(
                "Updates interrupted · information may be stale · {} last known approvals",
                self.waiting.len()
            );
        }
        if !self.waiting.is_empty() {
            return format!("Needs approval · {}", self.waiting.join(", "));
        }
        self.feed.last().map_or_else(
            || "Live · waiting for a run".into(),
            |event| format!("Latest · {}", describe(event)),
        )
    }
}

/// Keep event metadata only. Never send streamed text to the map or wallboard.
fn compact(events: Vec<hub::TraceEvent>) -> Vec<hub::TraceEvent> {
    let mut result = Vec::<hub::TraceEvent>::new();
    for mut event in events {
        event.text = String::new();
        if event.kind == "model.delta"
            && result.last().is_some_and(|p| {
                p.kind == event.kind && p.actor == event.actor && p.run_id == event.run_id
            })
        {
            continue;
        }
        result.push(event);
    }
    result
}

pub(super) fn update_feed(
    state: &mut Workspace,
    page: Option<hub::TracePage>,
    waiting: Option<Vec<String>>,
    messages_available: bool,
) -> bool {
    let d = &mut state.hub.dashboard;
    let stale = page.is_none() || waiting.is_none() || !messages_available;
    let mut changed = d.stale != stale;
    d.stale = stale;
    if let Some(page) = page {
        let feed = compact(page.events);
        changed |= d.feed != feed;
        d.feed = feed;
    }
    if let Some(waiting) = waiting {
        changed |= d.waiting != waiting;
        d.waiting = waiting;
    }
    changed && d.replay().is_none()
}

fn names(labels: Vec<String>) -> slint::ModelRc<slint::SharedString> {
    slint::ModelRc::new(slint::VecModel::from(
        labels.into_iter().map(Into::into).collect::<Vec<_>>(),
    ))
}

pub(super) fn open(window: &AppWindow, ws: &Arc<Mutex<Workspace>>, address: String) {
    let generation = {
        let mut state = ws.lock().expect("workspace");
        state.hub.dashboard = Dashboard::default();
        window.set_hub_squads(names(
            std::iter::once("All squads".to_owned())
                .chain(state.squad.squads.iter().map(|s| s.name.clone()))
                .collect(),
        ));
        state.hub.open_generation
    };
    window.set_hub_runs(names(vec!["Live".into()]));
    window.set_hub_run_index(0);
    window.set_hub_scope_index(0);
    window.set_hub_follow(false);
    let weak = window.as_weak();
    let ws = ws.clone();
    std::thread::spawn(move || {
        let (result, roster) =
            block_on(async { tokio::join!(hub::trace_runs(&address, 30), hub::bots(&address)) });
        let _ = slint::invoke_from_event_loop(move || {
            let Some(window) = weak.upgrade() else { return };
            if !super::hub_dots_open(&ws, generation) {
                return;
            }
            let mut state = ws.lock().expect("workspace");
            let d = &mut state.hub.dashboard;
            d.roster = roster.ok();
            match result {
                Ok(runs) => {
                    d.runs = runs;
                    let labels = std::iter::once("Live".into())
                        .chain(d.runs.iter().map(|r| {
                            let time = chrono::DateTime::from_timestamp(r.first_ts, 0)
                                .map(|t| {
                                    t.with_timezone(&chrono::Local)
                                        .format("%m/%d %H:%M:%S")
                                        .to_string()
                                })
                                .unwrap_or_default();
                            format!("{} · {} · {}", r.actor, time, r.state)
                        }))
                        .collect();
                    drop(state);
                    window.set_hub_runs(names(labels));
                    paint_hub(&window, &ws);
                }
                Err(_) => {
                    d.notice = "Live · run history unavailable".into();
                    drop(state);
                    paint_hub(&window, &ws);
                }
            }
        });
    });
}

enum Read {
    Squad(String),
    Run(String),
}
enum Answer {
    Squad(hub::SquadInfo),
    Run(Vec<hub::TraceEvent>),
}

fn choose(window: &AppWindow, ws: Arc<Mutex<Workspace>>, address: String, scope: bool, index: i32) {
    let Ok(index) = usize::try_from(index) else {
        return;
    };
    let (generation, version, read) = {
        let mut state = ws.lock().expect("workspace");
        let generation = state.hub.open_generation;
        let squad_id = index
            .checked_sub(1)
            .and_then(|i| state.squad.squads.get(i))
            .map(|s| s.id.clone());
        let d = &mut state.hub.dashboard;
        d.request = d.request.wrapping_add(1);
        d.notice.clear();
        d.events.clear();
        d.cursor = 0;
        d.scope = None;
        let read = if scope {
            squad_id.map(Read::Squad)
        } else {
            index
                .checked_sub(1)
                .and_then(|i| d.runs.get(i))
                .map(|r| Read::Run(r.run_id.clone()))
        };
        if read.is_some() {
            d.notice = "Loading…".into()
        }
        (generation, d.request, read)
    };
    window.set_hub_run_index(if scope { 0 } else { index as i32 });
    window.set_hub_scope_index(if scope { index as i32 } else { 0 });
    paint_hub(window, &ws);
    let Some(read) = read else { return };
    let weak = window.as_weak();
    std::thread::spawn(move || {
        let result = match read {
            Read::Squad(id) => block_on(hub::squad(&address, &id)).map(Answer::Squad),
            Read::Run(id) => block_on(hub::trace_run(&address, &id)).map(Answer::Run),
        };
        let _ = slint::invoke_from_event_loop(move || {
            let Some(window) = weak.upgrade() else { return };
            let mut state = ws.lock().expect("workspace");
            if !state.hub.open
                || state.hub.open_generation != generation
                || state.hub.dashboard.request != version
            {
                return;
            }
            let d = &mut state.hub.dashboard;
            d.notice.clear();
            match result {
                Ok(Answer::Squad(s)) => d.scope = Some(s),
                Ok(Answer::Run(events)) if !events.is_empty() => d.events = compact(events),
                _ => d.notice = "Could not load this selection · showing live data".into(),
            }
            let failed = !d.notice.is_empty();
            // Start a replay with the recorded actor selected. Subsequent manual
            // selections are independent of the cursor unless Follow is on.
            if let Some(actor) = d.replay().map(|e| e.actor.clone())
                && let Some((i, bot)) = state
                    .hub
                    .dashboard
                    .roster
                    .as_ref()
                    .unwrap_or(&state.bots)
                    .iter()
                    .enumerate()
                    .find(|(_, b)| matches(b, &actor))
            {
                state.hub.selected = hub_view::bot_id(bot, i);
            }
            drop(state);
            if failed {
                window.set_hub_run_index(0);
                window.set_hub_scope_index(0);
            }
            paint_hub(&window, &ws);
        });
    });
}

pub(super) fn wallboard(window: &AppWindow, ws: &Arc<Mutex<Workspace>>, on: bool) {
    let mut state = ws.lock().expect("workspace");
    let d = &mut state.hub.dashboard;
    let fullscreen = if on {
        d.fullscreen
            .get_or_insert_with(|| window.window().is_fullscreen());
        true
    } else {
        d.fullscreen
            .take()
            .unwrap_or_else(|| window.window().is_fullscreen())
    };
    drop(state);
    window.set_hub_wallboard(on);
    window.window().set_fullscreen(fullscreen);
}

pub(super) fn wire(window: &AppWindow, slot: &Arc<Mutex<Embedded>>, ws: &Arc<Mutex<Workspace>>) {
    window.on_hub_resize_map({
        let weak = window.as_weak();
        move |unit| {
            if let Some(w) = weak.upgrade() {
                w.set_hub_unit(unit);
                // Re-evaluate label space without rebuilding the projection or requesting a GL frame.
                let mut nodes: Vec<_> = w.get_hub_nodes().iter().collect();
                if w.get_hub_open() && !nodes.is_empty() {
                    arrange(&w, &mut nodes);
                    w.set_hub_nodes(slint::ModelRc::new(slint::VecModel::from(nodes)));
                }
            }
        }
    });
    window.on_hub_choose({
        let weak = window.as_weak();
        let ws = ws.clone();
        let slot = slot.clone();
        move |scope, index| {
            let Some(window) = weak.upgrade() else { return };
            let address = slot.lock().expect("address").address.clone();
            choose(&window, ws.clone(), address, scope, index);
        }
    });
    window.on_hub_seek({
        let weak = window.as_weak();
        let ws = ws.clone();
        move |index| {
            let Some(window) = weak.upgrade() else { return };
            let mut state = ws.lock().expect("workspace");
            let d = &mut state.hub.dashboard;
            d.cursor = (index.max(0) as usize).min(d.events.len().saturating_sub(1));
            drop(state);
            paint_hub(&window, &ws);
        }
    });
    window.on_hub_toggle_follow({
        let weak = window.as_weak();
        let ws = ws.clone();
        move || {
            let Some(window) = weak.upgrade() else { return };
            let mut state = ws.lock().expect("workspace");
            let d = &mut state.hub.dashboard;
            d.follow = !d.follow;
            window.set_hub_follow(d.follow);
            drop(state);
            paint_hub(&window, &ws);
        }
    });
    window.on_hub_toggle_wallboard({
        let weak = window.as_weak();
        let ws = ws.clone();
        move || {
            if let Some(w) = weak.upgrade() {
                wallboard(&w, &ws, !w.get_hub_wallboard());
            }
        }
    });
}

/// An unreported or empty total has no meaningful fraction.
pub(super) fn arc(value: i64, total: i64) -> String {
    if total <= 0 || value <= 0 {
        return String::new();
    }
    let fraction = (value as f64 / total as f64).min(0.99999);
    let angle = fraction * std::f64::consts::TAU;
    format!(
        "M 50 4 A 46 46 0 {} 1 {:.4} {:.4}",
        u8::from(fraction > 0.5),
        50.0 + 46.0 * angle.sin(),
        50.0 - 46.0 * angle.cos()
    )
}

/// Leave an arrow on the route even with motion switched off.
pub(super) fn trail(from: hub_view::Projection, to: hub_view::Projection) -> String {
    let (x, y) = ((from.nx + 1.5) * 1000., (from.ny + 1.5) * 1000.);
    let (dx, dy) = ((to.nx - from.nx) * 1000., (to.ny - from.ny) * 1000.);
    let (a, b) = (x + dx * 0.65, y + dy * 0.65);
    let length = dx.hypot(dy).max(1.);
    let (u, v) = (dx / length, dy / length);
    format!(
        "M {x} {y} L {} {} M {} {} L {a} {b} L {} {}",
        x + dx,
        y + dy,
        a - 44. * u - 24. * v,
        b - 44. * v + 24. * u,
        a - 44. * u + 24. * v,
        b - 44. * v - 24. * u
    )
}

/// Give the selected label first choice of space. Hide crowded secondary text rather
/// than drawing through another bot. The inspector retains its complete details.
pub(super) fn arrange(window: &AppWindow, nodes: &mut [super::HubNode]) {
    let unit = window.get_hub_unit().max(1.);
    let mut labels = Vec::<(f32, f32)>::new();
    let mut order: Vec<_> = (0..nodes.len()).rev().collect();
    order.sort_by_key(|&i| !nodes[i].selected);
    for i in order {
        let n = &nodes[i];
        if n.selected {
            window.set_hub_focus_x(n.nx);
            window.set_hub_focus_y(n.ny);
        }
        let x = n.nx * unit;
        let y = n.ny * unit
            + match n.kind.as_str() {
                "hub" => 18.,
                "bot" => 1.62 * n.radius * unit,
                _ => 1.5 * n.radius * unit,
            };
        let clear = labels
            .iter()
            .all(|(a, b)| (x - a).abs() > 145. || (y - b).abs() > 46.);
        let room = nodes.iter().enumerate().all(|(j, other)| {
            i == j
                || (x - other.nx * unit).abs() > 74. + other.radius * unit
                || (y + 21. - other.ny * unit).abs() > 22. + other.radius * unit
        });
        let show = n.selected || (room && clear);
        let detail = n.selected || (show && nodes.len() < 12);
        if show {
            labels.push((x, y));
        }
        nodes[i].show_label = show;
        nodes[i].show_detail = detail;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn inspection_is_separate_from_chat_and_uses_stable_ids() {
        i_slint_backend_testing::init_no_event_loop();
        let window = AppWindow::new().unwrap();
        let ws = Arc::new(Mutex::new(Workspace::default()));
        {
            let mut s = ws.lock().unwrap();
            s.bots = ["Planner", "Builder"]
                .iter()
                .map(|name| hub::BotInfo {
                    name: name.to_string(),
                    id: name.to_string(),
                    enabled: true,
                    ..Default::default()
                })
                .collect();
            s.hub.open = true;
        }
        window.set_hub_open(true);
        paint_hub(&window, &ws);
        let i = window
            .get_hub_nodes()
            .iter()
            .position(|n| n.name == "Builder")
            .unwrap();
        let slot = Arc::new(Mutex::new(Embedded::default()));
        let _timer = super::super::wire_hub(&window, &slot, &ws);
        let node = window.get_hub_nodes().row_data(i).unwrap();
        window.invoke_hub_hit(node.nx * 280., node.ny * 280., 280.);
        assert_eq!(window.get_hub_selected_name(), "Builder");
        super::super::close_hub(window.as_weak(), ws.clone());
        assert_eq!(
            super::super::conversation_name(&ws.lock().unwrap()),
            "Planner"
        );
        ws.lock().unwrap().hub.open = true;
        window.set_hub_open(true);
        paint_hub(&window, &ws);
        super::super::open_hub_conversation(window.as_weak(), slot, ws.clone());
        assert_eq!(
            super::super::conversation_name(&ws.lock().unwrap()),
            "Builder"
        );
        assert!(!window.get_hub_open());
    }

    #[test]
    fn another_squad_is_visible_without_switching_the_chat_roster() {
        i_slint_backend_testing::init_no_event_loop();
        let window = AppWindow::new().unwrap();
        let ws = Arc::new(Mutex::new(Workspace::default()));
        {
            let mut s = ws.lock().unwrap();
            let bot = |name: &str| hub::BotInfo {
                id: name.into(),
                name: name.into(),
                ..Default::default()
            };
            s.bots = vec![bot("Planner")];
            s.hub.dashboard.roster = Some(vec![bot("Builder"), bot("Planner")]);
            s.hub.dashboard.scope = Some(hub::SquadInfo {
                members: vec![hub::SquadMember {
                    id: "Builder".into(),
                    ..Default::default()
                }],
                ..Default::default()
            });
        }
        paint_hub(&window, &ws);
        assert_eq!(window.get_hub_bot_count(), 1);
        assert_eq!(window.get_hub_selected_name(), "Builder");
        assert_eq!(window.get_hub_selected_bot(), -1);
        assert_eq!(
            super::super::conversation_name(&ws.lock().unwrap()),
            "Planner"
        );
    }

    #[test]
    fn glyph_center_wins_even_when_depth_order_changes() {
        for count in [4, 10] {
            let map = hub_view::layout_3d(5, count);
            for yaw in [0.95, 0.4, 2.1, 3.6] {
                let camera = hub_view::Camera {
                    yaw,
                    ..hub_view::Camera::for_mode("3d")
                };
                let nodes: Vec<_> = map
                    .bots
                    .iter()
                    .chain(&map.clients)
                    .chain([&map.hub])
                    .map(|p| {
                        let pos = hub_view::project(*p, &camera);
                        super::super::HubNode {
                            nx: pos.nx,
                            ny: pos.ny,
                            radius: 0.075,
                            ..Default::default()
                        }
                    })
                    .collect();
                for unit in [200., 325.6, 480.] {
                    for (i, n) in nodes.iter().enumerate() {
                        assert_eq!(
                            hub_view::nearest(
                                nodes.iter().map(|node| (
                                    node.nx * unit,
                                    node.ny * unit,
                                    node.radius * unit
                                )),
                                n.nx * unit,
                                n.ny * unit
                            ),
                            Some(i)
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn replay_shows_no_future_actions_or_live_approvals() {
        let bot = hub::BotInfo {
            id: "b".into(),
            enabled: true,
            ..Default::default()
        };
        let mut d = Dashboard {
            waiting: vec!["b".into()],
            ..Default::default()
        };
        let mut n = hub_view::NodeData::default();
        d.decorate(&mut n, &bot);
        assert_eq!(n.state, "needs approval");
        d.events = compact(
            [
                "model.asked",
                "model.delta",
                "model.delta",
                "tool.started",
                "tool.finished",
                "run.finished",
            ]
            .iter()
            .map(|kind| hub::TraceEvent {
                kind: kind.to_string(),
                actor: "b".into(),
                tool: "run".into(),
                action: "date".into(),
                decision: "refused".into(),
                text: "private".into(),
                ..Default::default()
            })
            .collect(),
        );
        assert_eq!(d.events.len(), 5);
        assert!(d.events.iter().all(|e| e.text.is_empty()));
        for (i, phase) in ["thinking", "thinking", "executing", "blocked", "done"]
            .iter()
            .enumerate()
        {
            d.cursor = i;
            d.decorate(&mut n, &bot);
            assert_eq!(n.state, *phase);
            assert_eq!(n.has_command, i >= 2);
        }
        d.cursor = 0;
        d.decorate(&mut n, &bot);
        assert!(n.command.is_empty());
    }

    #[test]
    fn live_poll_failures_keep_pending_approvals_until_a_successful_empty_read() {
        let mut state = Workspace::default();
        let d = &mut state.hub.dashboard;
        d.waiting.push("Builder".into());
        assert!(update_feed(&mut state, None, None, false));
        assert_eq!(state.hub.dashboard.waiting, ["Builder"]);
        assert!(state.hub.dashboard.label().contains("stale"));
        assert!(!update_feed(&mut state, None, None, false));
        assert!(update_feed(
            &mut state,
            Some(hub::TracePage::default()),
            Some(vec![]),
            true
        ));
        assert!(state.hub.dashboard.waiting.is_empty());
        assert!(!state.hub.dashboard.label().contains("stale"));
    }

    #[test]
    fn unknown_totals_have_no_ring() {
        assert!(arc(10, 0).is_empty());
        assert!(arc(0, 25).is_empty());
        assert!(arc(75, 100).contains("0 1 1"));
    }
}
