//! The hub view's geometry and its data.
//!
//! The hub view is the installation drawn as a place: one hub, the bots around it, and the machines
//! and clients outside them. The default is a flat map; the orbit is the same graph projected through
//! a camera. Both are drawn with Slint primitives, so this module is only arithmetic — no graphics
//! context, no frame loop, and nothing to release when the view closes.
//!
//! Keeping the projection here rather than in the Slint source means it can be tested without a
//! window, which is the only way to be sure the orbit clamps, the rings stay rings, and a far node is
//! dimmer than a near one.

use crate::hub::{BotInfo, ChatMessage, MessageInfo};
use crate::transcript;

/// A point in the scene, before the camera.
///
/// The units are the map's, not pixels: the centre is `(0, 0, 0)`, the bots sit on a ring of about
/// 1.5, and the clients on a wider one. The Slint side multiplies the projection by the shorter half
/// of the scene, so one scene unit is the same distance on any window.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Vec3 {
    /// Right.
    pub x: f32,
    /// Down, as a screen does.
    pub y: f32,
    /// Away from the camera, before the orbit.
    pub z: f32,
}

impl Vec3 {
    /// A point.
    #[must_use]
    pub const fn new(x: f32, y: f32, z: f32) -> Self {
        Self { x, y, z }
    }
}

/// The orbit camera. `yaw` circles the hub, `pitch` lifts or lowers the eye, and `distance` is how
/// far the eye is from the centre.
///
/// `focal` is the projection's scale. It is a field rather than a constant so a test can compare two
/// projections without depending on the shipping lens.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Camera {
    /// Radians, around the vertical axis.
    pub yaw: f32,
    /// Radians, above the floor. Clamped by [`orbit`] so the view never turns over.
    pub pitch: f32,
    /// Scene units from the hub.
    pub distance: f32,
    /// The lens: larger values bring the scene closer without moving the camera.
    pub focal: f32,
}

impl Default for Camera {
    fn default() -> Self {
        Self {
            yaw: 0.0,
            pitch: 0.03,
            distance: 5.0,
            focal: 1.7,
        }
    }
}

impl Camera {
    /// The camera a mode starts with.
    ///
    /// Two dimensions use a shallow pitch so the rings read as rings; the orbit starts at an angle
    /// where the bots are not all hidden behind the hub.
    #[must_use]
    pub fn for_mode(mode: &str) -> Self {
        if mode == "3d" {
            Self {
                yaw: 0.95,
                pitch: 0.36,
                distance: 5.4,
                focal: 1.75,
            }
        } else {
            Self::default()
        }
    }
}

/// Where a scene point lands, and how far away it is.
///
/// `nx` and `ny` are in scene units after the lens: the Slint side multiplies them by the scene's
/// half-size. `depth` is signed, negative towards the camera, and `scale` is 1 for a point at the
/// camera's centre distance, so a node's radius can simply be multiplied by it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Projection {
    /// Horizontal position after the camera.
    pub nx: f32,
    /// Vertical position after the camera.
    pub ny: f32,
    /// Distance from the centre plane, negative towards the eye.
    pub depth: f32,
    /// Size relative to the centre plane.
    pub scale: f32,
}

/// Projects one scene point through a camera.
///
/// The rotation is yaw first, then pitch. The perspective divide is clamped at a small positive
/// distance: a point behind the eye would otherwise flip to the other side of the screen and a node
/// would jump across the map during a drag.
#[must_use]
pub fn project(point: Vec3, camera: &Camera) -> Projection {
    let (sin_yaw, cos_yaw) = camera.yaw.sin_cos();
    let (sin_pitch, cos_pitch) = camera.pitch.sin_cos();

    let x1 = point.x * cos_yaw + point.z * sin_yaw;
    let z1 = -point.x * sin_yaw + point.z * cos_yaw;
    let y1 = point.y * cos_pitch - z1 * sin_pitch;
    let z2 = point.y * sin_pitch + z1 * cos_pitch;

    let z = (z2 + camera.distance).max(0.2);
    let scale = camera.focal / z;
    let centre = camera.focal / camera.distance;

    Projection {
        nx: x1 * scale,
        ny: y1 * scale,
        depth: z2,
        scale: scale / centre,
    }
}

/// Drags the camera. The pitch is clamped just short of straight up and straight down, because a
/// graph seen from directly above or below loses the ring that makes it legible.
#[must_use]
pub fn orbit(camera: &Camera, dx: f32, dy: f32) -> Camera {
    const LIMIT: f32 = 1.05;
    let mut turned = *camera;
    turned.yaw += dx * 0.006;
    turned.pitch = (turned.pitch + dy * 0.005).clamp(-LIMIT, LIMIT);
    turned
}

/// Zooms the camera, with a floor and a ceiling so the hub cannot be lost inside the eye or shrunk to
/// a dot.
#[must_use]
pub fn zoom(camera: &Camera, delta: f32) -> Camera {
    let mut moved = *camera;
    moved.distance = (moved.distance + delta * 0.006).clamp(3.4, 9.5);
    moved
}

/// A ring of points, starting at `phase` radians and evenly spaced.
///
/// The ring is squashed on `x` when `stretch` is below 1, which lets a wide window use its width
/// without turning the inner ring into a straight line.
#[must_use]
pub fn ring(count: usize, radius: f32, phase: f32, y: f32, stretch: f32) -> Vec<Vec3> {
    if count == 0 {
        return Vec::new();
    }
    let step = std::f32::consts::TAU / count as f32;
    (0..count)
        .map(|index| {
            let angle = phase + step * index as f32;
            Vec3::new(angle.cos() * radius * stretch, y, angle.sin() * radius)
        })
        .collect()
}

/// Where every node sits in the flat map.
///
/// Bots are on the inner ring at the top, and clients on the outer ring offset by half a gap so the
/// two rings do not read as spokes from the same angle. The hub is the centre.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Layout {
    /// One point per bot, clockwise from the top.
    pub bots: Vec<Vec3>,
    /// One point per machine or client, clockwise from between the first two bots.
    pub clients: Vec<Vec3>,
    /// The hub, which is always the centre.
    pub hub: Vec3,
}

/// The flat map's layout: a tight inner ring and a wider outer one.
///
/// The flat map lies in the screen's own plane (`x` and `y`), not on the floor (`x` and `z`): a ring
/// on the floor seen through a zero-pitch camera is a straight line. The orbit uses the floor instead.
#[must_use]
pub fn layout_2d(bots: usize, clients: usize) -> Layout {
    let flat = |count: usize, radius: f32, phase: f32| -> Vec<Vec3> {
        ring(count, radius, phase, 0.0, 0.92)
            .into_iter()
            .map(|point| Vec3::new(point.x, point.z, 0.0))
            .collect()
    };
    Layout {
        bots: flat(bots, 1.45, -std::f32::consts::FRAC_PI_2),
        clients: flat(
            clients,
            2.45,
            -std::f32::consts::FRAC_PI_2 + std::f32::consts::PI / 4.0,
        ),
        hub: Vec3::default(),
    }
}

/// The orbit's layout: the same rings with a little height, so the camera has depth to show.
///
/// The hub stays at the centre and the bots keep the inner ring. Clients sit lower and further out,
/// which is where a person's own machines belong: they are around the team, not in it.
#[must_use]
pub fn layout_3d(bots: usize, clients: usize) -> Layout {
    Layout {
        bots: ring(bots, 1.45, -std::f32::consts::FRAC_PI_2, 0.05, 1.0),
        clients: ring(
            clients,
            2.45,
            -std::f32::consts::FRAC_PI_2 + std::f32::consts::PI / 4.0,
            -0.55,
            1.0,
        ),
        hub: Vec3::new(0.0, 0.15, 0.0),
    }
}

/// The layout for a mode, with an unknown mode falling back to the flat map.
#[must_use]
pub fn layout(mode: &str, bots: usize, clients: usize) -> Layout {
    if mode == "3d" {
        layout_3d(bots, clients)
    } else {
        layout_2d(bots, clients)
    }
}

/// How much of a node's opacity and size survives at a depth.
///
/// The near plane is brighter and larger, the far plane dimmer and smaller, but nothing goes to zero:
/// a far bot is still a bot a person can click, and its label still has to be readable. In the flat
/// map every node has the same depth and gets the same answer.
#[must_use]
pub fn depth_style(depth: f32) -> (f32, f32) {
    let opacity = (1.0 - (depth + 1.5) * 0.15).clamp(0.45, 1.0);
    let size = (1.0 - depth * 0.10).clamp(0.72, 1.22);
    (opacity, size)
}

/// How long a message counts as recent enough to draw a travelling dot.
///
/// One number for the map and its status line. A dot is a recent message, not a replay of the whole
/// mailbox: after this window the map is a still map again.
pub const DOT_SECONDS: i64 = 20;

/// One message travelling between two nodes.
///
/// `from` and `to` are the node identifiers the dot connects, and the points are the scene positions
/// the projection turns into pixels. The body is deliberately absent: the map shows traffic, never
/// what a message said.
#[derive(Clone, Debug, PartialEq)]
pub struct Dot {
    /// The sender marked this request as blocking.
    pub blocked: bool,
    /// The sender's node identifier (`bot-2`, or `hub` for the person).
    pub from: String,
    /// The recipient's node identifier.
    pub to: String,
    /// Where the dot starts, before the camera.
    pub from_point: Vec3,
    /// Where it lands, before the camera.
    pub to_point: Vec3,
    /// The sender's colour, as `#rrggbb`.
    pub color: String,
    /// `Planner → Builder` or `Planner → you`, for the status line and a screen reader.
    pub label: String,
    /// When the hub received it, for the age of the animation.
    pub created_at: i64,
}

/// Picks the dots for the recent messages, using only names that resolve to nodes.
///
/// A bot-to-bot message travels between those two bots. A message to `human` travels to the hub, and
/// a message from the person travels from the hub. A name the map does not know is skipped rather
/// than drawn to a guessed node: an unknown endpoint is not traffic on this map.
#[must_use]
pub fn dots(messages: &[MessageInfo], bots: &[BotInfo], map: &Layout, now: i64) -> Vec<Dot> {
    let mut seen = std::collections::HashSet::new();
    let recent = now.saturating_sub(DOT_SECONDS)..=now.saturating_add(5);
    messages
        .iter()
        .filter(|m| recent.contains(&m.created_at))
        .filter(|m| !m.message_id.is_empty() && seen.insert(&m.message_id))
        .filter_map(|m| message_dot(m, bots, map))
        .collect()
}

/// Resolve both endpoints before drawing any part of a handoff.
fn message_dot(message: &MessageInfo, bots: &[BotInfo], map: &Layout) -> Option<Dot> {
    let unique_bot = |name: &str| {
        let mut indices = bots.iter().enumerate().filter(|(_, bot)| bot.name == name);
        let (index, _) = indices.next()?;
        indices.next().is_none().then_some(index)
    };
    let person =
        |from: &str, origin: &str| from == aerie_store::mailbox::HUMAN || origin == "human";
    let (from, from_point, color) = if person(&message.from, &message.origin) {
        ("hub".to_owned(), map.hub, "#f5b74e".to_owned())
    } else {
        let index = unique_bot(&message.from)?;
        (
            bot_id(&bots[index], index),
            *map.bots.get(index)?,
            bots[index].color.clone(),
        )
    };
    let (to, to_point) = if message.to == aerie_store::mailbox::HUMAN {
        ("hub".to_owned(), map.hub)
    } else {
        let index = unique_bot(&message.to)?;
        (bot_id(&bots[index], index), *map.bots.get(index)?)
    };
    let label = format!(
        "{} \u{2192} {}",
        if from == "hub" { "you" } else { &message.from },
        if to == "hub" { "you" } else { &message.to }
    );
    Some(Dot {
        blocked: message.priority == "blocking",
        from,
        to,
        from_point,
        to_point,
        color: if color.is_empty() {
            "#5b9dff".to_owned()
        } else {
            color
        },
        label,
        created_at: message.created_at,
    })
}

/// One recorded command, as a bot's terminal shows it.
///
/// `command` is the action exactly as the transcript stored it, and `detail` is the tool and decision
/// the hub recorded. Neither is derived from a role, a colour, or a guess.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct TerminalLine {
    /// The action, verbatim.
    pub command: String,
    /// The tool and its decision, such as `run · allowed`.
    pub detail: String,
}

/// Reads the last `limit` recorded calls out of a conversation.
///
/// This is the only place a terminal line comes from. A bot with no history has no lines, and the
/// terminal says so rather than showing a plausible command.
#[must_use]
pub fn terminal_lines(messages: &[ChatMessage], limit: usize) -> Vec<TerminalLine> {
    let mut lines: Vec<TerminalLine> = messages
        .iter()
        .filter(|message| message.role == transcript::CALL_ROLE)
        .map(|message| {
            let step = transcript::decode(&message.content);
            TerminalLine {
                command: if step.action.is_empty() {
                    step.tool.clone()
                } else {
                    step.action
                },
                detail: [step.tool.as_str(), step.decision.as_str()]
                    .iter()
                    .filter(|part| !part.is_empty())
                    .copied()
                    .collect::<Vec<_>>()
                    .join(" \u{b7} "),
            }
        })
        .filter(|line| !line.command.is_empty())
        .collect();
    if lines.len() > limit {
        lines.drain(..lines.len() - limit);
    }
    lines
}

/// The last thing the person asked this bot, clipped so one long prompt does not fill the inspector.
#[must_use]
pub fn current_task(messages: &[ChatMessage]) -> String {
    const LIMIT: usize = 120;
    let Some(message) = messages.iter().rev().find(|message| message.role == "user") else {
        return String::new();
    };
    let text = message.content.trim();
    if text.chars().count() <= LIMIT {
        return text.to_owned();
    }
    let kept: String = text.chars().take(LIMIT).collect();
    format!("{kept}\u{2026}")
}

/// The words one node carries, before it is given a position.
///
/// This is deliberately independent of Slint: a test can build one from a [`BotInfo`] and a
/// conversation and check that the terminal line is the one the transcript stored.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct NodeData {
    /// A stable identifier for the node, not a row index.
    pub id: String,
    /// The name a person reads.
    pub name: String,
    /// What it is in the team: a role, or `machine`, `client`, or `hub`.
    pub role: String,
    /// The state as a word: `running`, `asleep`, `connected`, or the hub's address.
    pub state: String,
    /// `hub`, `bot`, `machine`, or `client`.
    pub kind: String,
    /// The bot's body colour, or the client colour for a machine.
    pub color: String,
    /// The index in the window's bot list, or -1 when this is not a bot.
    pub bot_index: i32,
    /// The last recorded command, verbatim.
    pub command: String,
    /// The tool and decision behind that command.
    pub command_detail: String,
    /// The command before it.
    pub previous: String,
    /// That command's tool and decision.
    pub previous_detail: String,
    /// False when this bot has no recorded call yet.
    pub has_command: bool,
    /// The selected bot's last prompt, or a client's address.
    pub detail: String,
    /// The model the bot asks for, or empty when the node is not a bot.
    pub model: String,
    /// How many recorded calls the bot has in this window.
    pub calls: i32,
    /// Input tokens of the calls running now, or zero when nothing is running.
    pub context_tokens: i64,
    /// Cost of the calls running now, or the hour's cost when nothing is running.
    pub cost_micros: i64,
    /// True when `cost_micros` is the hour's total rather than this run's.
    pub cost_hourly: bool,
    /// Active input share and hourly priced spend share, as SVG arcs.
    pub input_arc: String,
    /// Share of the hour's priced cost.
    pub spend_arc: String,
    /// True when the number is an estimate or an unpriced model.
    pub estimated: bool,
    /// How long the running call has been going, in seconds.
    pub elapsed_seconds: i64,
}

/// The colour a machine or client node is drawn in: the hub's blue-grey, never a bot's identity.
pub const CLIENT_COLOR: &str = "#7aa2c9";

/// Stable across list changes. Older hubs can omit the identifier.
#[must_use]
pub fn bot_id(bot: &BotInfo, index: usize) -> String {
    if bot.id.is_empty() {
        format!("bot-{index}")
    } else {
        format!("bot:{}", bot.id)
    }
}

/// Builds the data for one bot node.
///
/// The role, model, and state are the hub's. The commands are the transcript's, and a bot with none
/// says so — the terminal is never filled from the bot's role.
#[must_use]
pub fn bot_node(bot: &BotInfo, index: usize, messages: Option<&[ChatMessage]>) -> NodeData {
    let mut lines = messages.map_or_else(Vec::new, |messages| terminal_lines(messages, 2));
    lines.reverse();
    let role = if bot.role.is_empty() {
        "bot".to_owned()
    } else {
        bot.role.clone()
    };
    let state = run_state(
        bot,
        if bot.enabled {
            "run unknown"
        } else {
            "disabled"
        },
    );
    let detail = messages.map(current_task).unwrap_or_default();
    NodeData {
        id: bot_id(bot, index),
        name: bot.name.clone(),
        role,
        state,
        kind: "bot".to_owned(),
        color: bot.color.clone(),
        bot_index: i32::try_from(index).unwrap_or(-1),
        command: lines
            .first()
            .map(|line| line.command.clone())
            .unwrap_or_default(),
        command_detail: lines
            .first()
            .map(|line| line.detail.clone())
            .unwrap_or_default(),
        previous: lines
            .get(1)
            .map(|line| line.command.clone())
            .unwrap_or_default(),
        previous_detail: lines
            .get(1)
            .map(|line| line.detail.clone())
            .unwrap_or_default(),
        has_command: !lines.is_empty(),
        detail,
        model: if bot.model.is_empty() {
            "auto · the router chooses".to_owned()
        } else {
            bot.model.clone()
        },
        calls: i32::try_from(messages.map_or(0, |messages| {
            messages
                .iter()
                .filter(|message| message.role == transcript::CALL_ROLE)
                .count()
        }))
        .unwrap_or(0),
        ..NodeData::default()
    }
}

/// Builds the hub node: its address, and the fact that the audit chain is live.
#[must_use]
pub fn hub_node(address: &str, bots: usize, clients: usize) -> NodeData {
    let state = if address.is_empty() {
        "loopback".to_owned()
    } else {
        address.to_owned()
    };
    NodeData {
        id: "hub".to_owned(),
        name: "Hub".to_owned(),
        role: "the installation".to_owned(),
        state,
        kind: "hub".to_owned(),
        color: "#8fb7e8".to_owned(),
        bot_index: -1,
        detail: format!("{bots} bots · {clients} clients · audit chain live"),
        has_command: false,
        ..NodeData::default()
    }
}

/// Builds a machine or client node.
#[must_use]
pub fn client_node(id: &str, name: &str, detail: &str, state: &str, kind: &str) -> NodeData {
    NodeData {
        id: id.to_owned(),
        name: name.to_owned(),
        role: kind.to_owned(),
        state: state.to_owned(),
        kind: kind.to_owned(),
        color: CLIENT_COLOR.to_owned(),
        bot_index: -1,
        detail: detail.to_owned(),
        has_command: false,
        ..NodeData::default()
    }
}

/// Show the run independently of the computer lifecycle.
pub fn run_state(bot: &BotInfo, run: &str) -> String {
    if bot.computer.is_empty() {
        run.into()
    } else {
        format!("{run} · computer {}", bot.computer)
    }
}

/// Choose the closest visible centre within a glyph or its minimum touch target.
pub fn nearest(nodes: impl Iterator<Item = (f32, f32, f32)>, x: f32, y: f32) -> Option<usize> {
    nodes
        .enumerate()
        .filter_map(|(i, (nx, ny, r))| {
            let distance = (nx - x).hypot(ny - y);
            (distance <= r.max(22.0)).then_some((i, distance))
        })
        .min_by(|a, b| a.1.total_cmp(&b.1))
        .map(|(i, _)| i)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn near(a: f32, b: f32) -> bool {
        (a - b).abs() < 0.001
    }

    fn message(role: &'static str, content: &str) -> ChatMessage {
        ChatMessage {
            role,
            content: content.to_owned(),
            sender: String::new(),
            thread_id: String::new(),
            created_at: 0,
        }
    }

    fn call(tool: &str, action: &str, decision: &str) -> ChatMessage {
        message(
            transcript::CALL_ROLE,
            &transcript::encode(&transcript::Step {
                tool: tool.to_owned(),
                action: action.to_owned(),
                decision: decision.to_owned(),
            }),
        )
    }

    #[test]
    fn the_centre_projects_to_the_centre() {
        let projected = project(Vec3::default(), &Camera::default());
        assert!(near(projected.nx, 0.0));
        assert!(near(projected.ny, 0.0));
        assert!(near(projected.depth, 0.0));
        assert!(near(projected.scale, 1.0));
    }

    #[test]
    fn a_point_to_the_right_lands_on_the_right() {
        let camera = Camera::default();
        let right = project(Vec3::new(1.0, 0.0, 0.0), &camera);
        let left = project(Vec3::new(-1.0, 0.0, 0.0), &camera);
        assert!(right.nx > 0.0);
        assert!(left.nx < 0.0);
        assert!(near(right.nx, -left.nx));
    }

    #[test]
    fn a_point_below_lands_below() {
        let projected = project(Vec3::new(0.0, 1.0, 0.0), &Camera::default());
        assert!(projected.ny > 0.0);
    }

    #[test]
    fn a_nearer_point_is_larger_than_a_farther_one() {
        let camera = Camera::default();
        let near_point = project(Vec3::new(0.0, 0.0, -1.0), &camera);
        let far_point = project(Vec3::new(0.0, 0.0, 1.0), &camera);
        assert!(near_point.scale > far_point.scale);
        assert!(near_point.depth < far_point.depth);
    }

    #[test]
    fn the_orbit_turns_the_scene_and_the_flat_map_does_not() {
        let flat = Camera::for_mode("2d");
        let orbit = Camera::for_mode("3d");
        assert_ne!(flat.yaw, orbit.yaw);
        assert_ne!(flat.pitch, orbit.pitch);
        // A yaw of a quarter turn swaps right and away.
        let camera = Camera {
            yaw: std::f32::consts::FRAC_PI_2,
            ..Camera::default()
        };
        let projected = project(Vec3::new(1.0, 0.0, 0.0), &camera);
        assert!(near(projected.nx, 0.0));
        assert!(near(projected.depth, -1.0));
    }

    #[test]
    fn a_drag_clamps_the_pitch_rather_than_turning_over() {
        let camera = Camera::default();
        let up = orbit(&camera, 0.0, 10_000.0);
        let down = orbit(&camera, 0.0, -10_000.0);
        assert!(up.pitch <= 1.05 + f32::EPSILON);
        assert!(down.pitch >= -1.05 - f32::EPSILON);
        assert!(up.pitch > down.pitch);
    }

    #[test]
    fn a_drag_turns_the_yaw_in_the_dragged_direction() {
        let camera = Camera::default();
        let turned = orbit(&camera, 200.0, 0.0);
        assert!(turned.yaw > camera.yaw);
        let back = orbit(&camera, -200.0, 0.0);
        assert!(back.yaw < camera.yaw);
    }

    #[test]
    fn zoom_stays_between_the_floor_and_the_ceiling() {
        let camera = Camera::default();
        assert!(near(zoom(&camera, 100_000.0).distance, 9.5));
        assert!(near(zoom(&camera, -100_000.0).distance, 3.4));
        let closer = zoom(&camera, -100.0);
        assert!(closer.distance < camera.distance);
    }

    #[test]
    fn a_ring_is_evenly_spaced_and_round() {
        let points = ring(4, 2.0, 0.0, 0.5, 1.0);
        assert_eq!(points.len(), 4);
        for (index, point) in points.iter().enumerate() {
            assert!(near(point.y, 0.5));
            let expected = std::f32::consts::TAU / 4.0 * index as f32;
            assert!(near(point.x, expected.cos() * 2.0));
            assert!(near(point.z, expected.sin() * 2.0));
        }
    }

    #[test]
    fn an_empty_ring_has_no_points_and_does_not_divide_by_zero() {
        assert!(ring(0, 1.0, 0.0, 0.0, 1.0).is_empty());
    }

    #[test]
    fn the_flat_map_puts_bots_inside_clients_and_the_hub_in_the_middle() {
        let map = layout_2d(5, 4);
        assert_eq!(map.bots.len(), 5);
        assert_eq!(map.clients.len(), 4);
        assert_eq!(map.hub, Vec3::default());
        for bot in &map.bots {
            assert!((bot.x * bot.x + bot.y * bot.y).sqrt() < 1.6);
            assert!(near(bot.z, 0.0));
        }
        for client in &map.clients {
            assert!((client.x * client.x + client.y * client.y).sqrt() > 2.3);
            assert!(near(client.z, 0.0));
        }
        // The flat map has no height to sort by.
        assert!(map.bots.iter().all(|bot| near(bot.z, 0.0)));
        assert!(map.clients.iter().all(|client| near(client.z, 0.0)));
    }

    #[test]
    fn the_orbit_layout_is_the_same_rings_in_depth() {
        let map = layout_3d(5, 4);
        assert_eq!(map.bots.len(), 5);
        assert_eq!(map.clients.len(), 4);
        assert!(map.bots.iter().all(|bot| !near(bot.y, 0.0)));
        assert!(map.clients.iter().all(|client| client.y < 0.0));
        assert!(!near(map.hub.y, 0.0));
    }

    #[test]
    fn an_unknown_mode_is_the_flat_map() {
        assert_eq!(layout("nonsense", 3, 2), layout_2d(3, 2));
        assert_eq!(layout("3d", 3, 2), layout_3d(3, 2));
    }

    #[test]
    fn the_second_node_of_a_ring_is_not_the_first() {
        let bots = layout_2d(4, 0).bots;
        assert_ne!(bots[0], bots[1]);
    }

    #[test]
    fn a_far_node_is_dimmer_and_smaller_but_never_invisible() {
        let (near_opacity, near_size) = depth_style(-1.0);
        let (far_opacity, far_size) = depth_style(1.0);
        assert!(near_opacity > far_opacity);
        assert!(near_size > far_size);
        let (floor_opacity, floor_size) = depth_style(100.0);
        assert!(floor_opacity >= 0.45);
        assert!(floor_size >= 0.72);
    }

    #[test]
    fn every_projected_centre_selects_its_node() {
        for clients in [4, 10] {
            let map = layout_3d(5, clients);
            for step in -8..=8 {
                let camera = Camera {
                    yaw: Camera::default().yaw + step as f32 * 0.2,
                    ..Camera::default()
                };
                for unit in [160.0, 270.0, 340.0] {
                    let nodes: Vec<_> = map
                        .bots
                        .iter()
                        .chain(&map.clients)
                        .map(|p| {
                            let pos = project(*p, &camera);
                            (pos.nx * unit, pos.ny * unit, 25.0)
                        })
                        .collect();
                    for (i, &(x, y, _)) in nodes.iter().enumerate() {
                        assert_eq!(nearest(nodes.iter().copied(), x, y), Some(i));
                    }
                }
            }
        }
    }

    #[test]
    fn a_terminal_shows_only_the_recorded_actions_in_order() {
        let history = [
            message("user", "tidy up"),
            call("run", "ls -1", "allowed"),
            call("write_file", "summary.txt", "refused"),
            message("assistant", "done"),
        ];
        let lines = terminal_lines(&history, 2);
        let node = bot_node(&BotInfo::default(), 0, Some(&history));
        assert_eq!(node.command, "summary.txt");
        assert_eq!(node.command_detail, "write_file · refused");
        assert_eq!(node.previous, "ls -1");
        assert_eq!(node.previous_detail, "run · allowed");
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[0].command, "ls -1");
        assert_eq!(lines[0].detail, "run \u{b7} allowed");
        let node = bot_node(&BotInfo::default(), 0, Some(&history));
        assert_eq!(node.command, "summary.txt");
        assert!(node.command_detail.contains("refused"));
        assert_eq!(node.previous, "ls -1");
        assert_eq!(lines[1].command, "summary.txt");
        assert_eq!(lines[1].detail, "write_file \u{b7} refused");
    }

    #[test]
    fn a_bot_with_no_history_has_no_command() {
        assert!(terminal_lines(&[message("assistant", "hello")], 2).is_empty());
        let bot = BotInfo {
            name: "Planner".to_owned(),
            role: "coordinator".to_owned(),
            computer: "awake".to_owned(),
            enabled: true,
            ..BotInfo::default()
        };
        let node = bot_node(&bot, 0, None);
        assert!(!node.has_command);
        assert!(node.command.is_empty());
        assert_eq!(node.role, "coordinator");
        assert_eq!(node.state, "run unknown · computer awake");
    }

    #[test]
    fn the_current_task_is_the_last_prompt_and_is_clipped() {
        let history = [
            message("user", "first"),
            message("assistant", "answer"),
            message("user", "second"),
        ];
        assert_eq!(current_task(&history), "second");
        let long = "x".repeat(200);
        let clipped = current_task(&[message("user", &long)]);
        assert!(clipped.ends_with('\u{2026}'));
        assert_eq!(clipped.chars().count(), 121);
    }

    #[test]
    fn the_hub_says_what_it_is_connected_to() {
        let node = hub_node("127.0.0.1:44151", 5, 4);
        assert_eq!(node.kind, "hub");
        assert_eq!(node.state, "127.0.0.1:44151");
        assert!(node.detail.contains("5 bots"));
        assert!(node.detail.contains("4 clients"));
        assert!(node.detail.contains("audit chain live"));
    }

    fn bot(name: &str, color: &str) -> BotInfo {
        BotInfo {
            name: name.to_owned(),
            color: color.to_owned(),
            ..BotInfo::default()
        }
    }

    fn traffic(id: &str, from: &str, to: &str, at: i64) -> MessageInfo {
        MessageInfo {
            message_id: id.to_owned(),
            thread_id: "t-1".to_owned(),
            from: from.to_owned(),
            to: to.to_owned(),
            kind: "request".to_owned(),
            priority: "normal".to_owned(),
            origin: if from == "human" {
                "human".to_owned()
            } else {
                "bot".to_owned()
            },
            body: "this must not reach the map".to_owned(),
            reply_to: String::new(),
            via: String::new(),
            visibility: "private".to_owned(),
            created_at: at,
            delivered_at: 0,
            read_at: 0,
        }
    }

    #[test]
    fn a_bot_to_bot_message_travels_between_the_two_bot_nodes() {
        let bots = [bot("Planner", "#8fb7e8"), bot("Builder", "#34d399")];
        let map = layout_2d(2, 0);
        let dots = dots(
            &[traffic("m-1", "Planner", "Builder", 1_000)],
            &bots,
            &map,
            1_000,
        );
        assert_eq!(dots.len(), 1);
        assert_eq!(dots[0].from, "bot-0");
        assert_eq!(dots[0].to, "bot-1");
        assert_eq!(dots[0].from_point, map.bots[0]);
        assert_eq!(dots[0].to_point, map.bots[1]);
        assert_eq!(dots[0].label, "Planner \u{2192} Builder");
        assert!(
            !dots[0].label.contains("this must not"),
            "the body never travels"
        );
    }

    #[test]
    fn blocking_handoff_is_drawn_once_and_ambiguous_endpoints_are_skipped() {
        let mut bots = vec![bot("Planner", "#112233"), bot("Builder", "#abcdef")];
        let mut row = traffic("unique", "Planner", "Builder", 1000);
        row.priority = "blocking".into();
        let messages = [row.clone(), row];
        let recent = dots(&messages, &bots, &layout_3d(2, 0), 1001);
        assert_eq!(recent.len(), 1);
        assert!(recent[0].blocked);
        bots.push(bot("Builder", "#ffffff"));
        assert!(dots(&messages, &bots, &layout_3d(3, 0), 1001).is_empty());
    }

    #[test]
    fn a_message_to_the_person_pulses_toward_the_hub() {
        let bots = [bot("Aerie", "#8fb7e8")];
        let map = layout_2d(1, 0);
        let dots = dots(
            &[traffic("m-1", "Aerie", "human", 1_000)],
            &bots,
            &map,
            1_000,
        );
        assert_eq!(dots.len(), 1);
        assert_eq!(dots[0].from, "bot-0");
        assert_eq!(dots[0].to, "hub");
        assert_eq!(dots[0].to_point, map.hub);
        assert_eq!(dots[0].label, "Aerie \u{2192} you");
    }

    #[test]
    fn a_message_from_the_person_travels_from_the_hub() {
        let bots = [bot("Aerie", "#8fb7e8")];
        let map = layout_2d(1, 0);
        let dots = dots(
            &[traffic("m-1", "human", "Aerie", 1_000)],
            &bots,
            &map,
            1_000,
        );
        assert_eq!(dots.len(), 1);
        assert_eq!(dots[0].from, "hub");
        assert_eq!(dots[0].to, "bot-0");
        assert_eq!(dots[0].from_point, map.hub);
        assert_eq!(dots[0].label, "you \u{2192} Aerie");
    }

    #[test]
    fn no_messages_and_stale_messages_draw_no_dots() {
        let bots = [bot("Planner", "#8fb7e8"), bot("Builder", "#34d399")];
        let map = layout_2d(2, 0);
        assert!(dots(&[], &bots, &map, 1_000).is_empty());
        assert!(
            dots(
                &[traffic("m-1", "Planner", "Builder", 900)],
                &bots,
                &map,
                1_000 + DOT_SECONDS
            )
            .is_empty(),
            "an old message is history, not a travelling dot"
        );
    }

    #[test]
    fn an_endpoint_the_map_does_not_know_is_not_drawn_to_a_guess() {
        let bots = [bot("Planner", "#8fb7e8")];
        let map = layout_2d(1, 0);
        assert!(
            dots(
                &[traffic("m-1", "Planner", "Nobody", 1_000)],
                &bots,
                &map,
                1_000
            )
            .is_empty()
        );
        assert!(
            dots(
                &[traffic("m-1", "Nobody", "Planner", 1_000)],
                &bots,
                &map,
                1_000
            )
            .is_empty()
        );
    }
}
