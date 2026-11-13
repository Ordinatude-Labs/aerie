//! The broadcast scene and its software renderer.
//!
//! The scene is a read-only projection of the hub's bot list and recent mailbox traffic. It never
//! carries a prompt, a tool result, or a secret: the renderer only draws names, states, roles,
//! colours, and message endpoints.
//!
//! Frames are raw RGB24, the input ffmpeg's `rawvideo` demuxer expects. The map is a fixed 2D
//! layout; there is no camera control and no GPU context.

const BACKGROUND: [u8; 3] = [12, 17, 24];
const HUB: [u8; 3] = [59, 110, 165];
const EDGE: [u8; 3] = [42, 57, 76];
const TEXT: [u8; 3] = [232, 238, 245];
const MUTED: [u8; 3] = [126, 142, 160];
const MESSAGE: [u8; 3] = [245, 183, 78];
const PALETTE: [[u8; 3]; 6] = [
    [217, 119, 87],
    [91, 157, 255],
    [82, 196, 148],
    [178, 132, 235],
    [232, 96, 120],
    [86, 193, 204],
];

/// One bot, as the scene needs it.
#[derive(Clone, Debug, Default)]
pub(crate) struct Bot {
    pub(crate) id: String,
    pub(crate) name: String,
    pub(crate) role: String,
    pub(crate) model: String,
    pub(crate) enabled: bool,
    pub(crate) computer: String,
    pub(crate) color: String,
}

/// One recent message endpoint, without its body.
#[derive(Clone, Debug, Default)]
pub(crate) struct Message {
    pub(crate) from: String,
    pub(crate) to: String,
    pub(crate) created_at: i64,
}

/// Everything one frame draws.
#[derive(Clone, Debug, Default)]
pub(crate) struct Scene {
    pub(crate) bots: Vec<Bot>,
    pub(crate) messages: Vec<Message>,
    pub(crate) updated_at: i64,
}

/// A position on the canvas.
#[derive(Clone, Copy, Debug)]
struct Point {
    x: i32,
    y: i32,
}

/// Renders one RGB24 frame.
///
/// `now` is Unix seconds, used for the clock and the message animation.
pub(crate) fn render(scene: &Scene, width: u32, height: u32, now: i64) -> Vec<u8> {
    let width = width.max(320);
    let height = height.max(180);
    let mut frame = vec![0u8; (width * height * 3) as usize];
    fill(&mut frame, width, height, BACKGROUND);

    let centre = Point {
        x: (width / 2) as i32,
        y: (height / 2) as i32,
    };
    let radius = (width.min(height) as f32 * 0.30) as i32;
    let positions: Vec<Point> = scene
        .bots
        .iter()
        .enumerate()
        .map(|(index, _)| {
            let angle = -std::f32::consts::FRAC_PI_2
                + std::f32::consts::TAU * index as f32 / scene.bots.len().max(1) as f32;
            Point {
                x: centre.x + (radius as f32 * angle.cos()) as i32,
                y: centre.y + (radius as f32 * angle.sin()) as i32,
            }
        })
        .collect();

    for point in &positions {
        line(&mut frame, width, height, centre, *point, EDGE);
    }

    draw_messages(&mut frame, width, height, scene, centre, &positions, now);
    circle(&mut frame, width, height, centre, 42, HUB);
    text(
        &mut frame,
        width,
        height,
        "HUB",
        centre.x - 24,
        centre.y - 6,
        2,
        TEXT,
    );

    for (index, bot) in scene.bots.iter().enumerate() {
        let point = positions[index];
        let colour = bot_colour(bot, index);
        circle(&mut frame, width, height, point, 20, colour);
        let label = short_name(&bot.name, 12);
        let label_width = label.chars().count() as i32 * 6 * 2;
        text(
            &mut frame,
            width,
            height,
            &label,
            point.x - label_width / 2,
            point.y + 28,
            2,
            TEXT,
        );
        let state = if !bot.enabled {
            "OFF"
        } else if !bot.role.is_empty() {
            &bot.role
        } else if bot.computer.is_empty() {
            "READY"
        } else {
            &bot.computer
        };
        let state = short_name(state, 12);
        let state_width = state.chars().count() as i32 * 6;
        text(
            &mut frame,
            width,
            height,
            &state,
            point.x - state_width / 2,
            point.y + 46,
            1,
            MUTED,
        );
        if !bot.model.is_empty() {
            let model = short_name(&bot.model, 14);
            let model_width = model.chars().count() as i32 * 6;
            text(
                &mut frame,
                width,
                height,
                &model,
                point.x - model_width / 2,
                point.y + 58,
                1,
                MUTED,
            );
        }
    }

    text(&mut frame, width, height, "AERIE", 24, 22, 3, TEXT);
    let live = now.saturating_sub(scene.updated_at) <= 5;
    text(
        &mut frame,
        width,
        height,
        if live { "LIVE" } else { "STALE" },
        width as i32 - 24 - 5 * 6 * 2,
        26,
        2,
        if live { MESSAGE } else { MUTED },
    );
    let bots = format!(
        "{} BOT{}",
        scene.bots.len(),
        if scene.bots.len() == 1 { "" } else { "S" }
    );
    text(
        &mut frame,
        width,
        height,
        &bots,
        24,
        height as i32 - 34,
        2,
        MUTED,
    );
    text(
        &mut frame,
        width,
        height,
        "READ ONLY",
        width as i32 - 24 - 9 * 6 * 2,
        height as i32 - 34,
        2,
        MUTED,
    );
    let clock = utc_clock(now);
    text(
        &mut frame,
        width,
        height,
        &clock,
        width as i32 - 24 - 8 * 6 * 2,
        26,
        2,
        TEXT,
    );
    frame
}

/// Draws a dot along each edge for a message younger than [`MESSAGE_SECONDS`].
const MESSAGE_SECONDS: i64 = 8;

fn draw_messages(
    frame: &mut [u8],
    width: u32,
    height: u32,
    scene: &Scene,
    hub: Point,
    positions: &[Point],
    now: i64,
) {
    for message in &scene.messages {
        let age = now.saturating_sub(message.created_at);
        if !(0..=MESSAGE_SECONDS).contains(&age) {
            continue;
        }
        let Some(from) = endpoint(scene, positions, &message.from, hub) else {
            continue;
        };
        let Some(to) = endpoint(scene, positions, &message.to, hub) else {
            continue;
        };
        let progress = age as f32 / MESSAGE_SECONDS as f32;
        let point = Point {
            x: from.x + ((to.x - from.x) as f32 * progress) as i32,
            y: from.y + ((to.y - from.y) as f32 * progress) as i32,
        };
        circle(frame, width, height, point, 5, MESSAGE);
    }
}

fn endpoint(scene: &Scene, positions: &[Point], name: &str, hub: Point) -> Option<Point> {
    if name == "human" || name == "you" {
        return Some(hub);
    }
    scene
        .bots
        .iter()
        .position(|bot| bot.name == name || bot.id == name)
        .and_then(|index| positions.get(index).copied())
}

fn bot_colour(bot: &Bot, index: usize) -> [u8; 3] {
    parse_hex(&bot.color).unwrap_or(PALETTE[index % PALETTE.len()])
}

fn parse_hex(value: &str) -> Option<[u8; 3]> {
    let value = value.trim().strip_prefix('#')?;
    if value.len() != 6 {
        return None;
    }
    let red = u8::from_str_radix(&value[0..2], 16).ok()?;
    let green = u8::from_str_radix(&value[2..4], 16).ok()?;
    let blue = u8::from_str_radix(&value[4..6], 16).ok()?;
    Some([red, green, blue])
}

fn short_name(value: &str, limit: usize) -> String {
    let mut out: String = value.chars().take(limit).collect();
    out.make_ascii_uppercase();
    out
}

fn utc_clock(now: i64) -> String {
    let seconds = now.rem_euclid(86_400);
    format!(
        "{:02}:{:02}:{:02}",
        seconds / 3_600,
        (seconds % 3_600) / 60,
        seconds % 60
    )
}

fn fill(frame: &mut [u8], width: u32, height: u32, colour: [u8; 3]) {
    for y in 0..height {
        for x in 0..width {
            put(frame, width, x as i32, y as i32, colour);
        }
    }
}

fn put(frame: &mut [u8], width: u32, x: i32, y: i32, colour: [u8; 3]) {
    if x < 0 || y < 0 || x >= width as i32 {
        return;
    }
    let index = (y as u32 * width + x as u32) as usize * 3;
    if index + 2 >= frame.len() {
        return;
    }
    frame[index] = colour[0];
    frame[index + 1] = colour[1];
    frame[index + 2] = colour[2];
}

fn circle(frame: &mut [u8], width: u32, height: u32, centre: Point, radius: i32, colour: [u8; 3]) {
    let radius = radius.max(1);
    for y in -radius..=radius {
        for x in -radius..=radius {
            if x * x + y * y <= radius * radius {
                put(frame, width, centre.x + x, centre.y + y, colour);
            }
        }
    }
    let _ = height;
}

fn line(frame: &mut [u8], width: u32, height: u32, from: Point, to: Point, colour: [u8; 3]) {
    let (mut x, mut y) = (from.x, from.y);
    let dx = (to.x - from.x).abs();
    let dy = -(to.y - from.y).abs();
    let sx = if from.x < to.x { 1 } else { -1 };
    let sy = if from.y < to.y { 1 } else { -1 };
    let mut error = dx + dy;
    loop {
        put(frame, width, x, y, colour);
        if x == to.x && y == to.y {
            break;
        }
        let doubled = 2 * error;
        if doubled >= dy {
            error += dy;
            x += sx;
        }
        if doubled <= dx {
            error += dx;
            y += sy;
        }
    }
    let _ = height;
}

#[allow(clippy::too_many_arguments)]
fn text(
    frame: &mut [u8],
    width: u32,
    height: u32,
    value: &str,
    x: i32,
    y: i32,
    scale: i32,
    colour: [u8; 3],
) {
    let mut cursor = x;
    for character in value.chars() {
        let Some(rows) = glyph(character) else {
            cursor += 6 * scale;
            continue;
        };
        draw_glyph(frame, width, &rows, cursor, y, scale, colour);
        cursor += 6 * scale;
    }
    let _ = height;
}

/// Draws one 5x7 glyph at `scale`, one filled block per set bit.
fn draw_glyph(
    frame: &mut [u8],
    width: u32,
    rows: &[u8; 7],
    x: i32,
    y: i32,
    scale: i32,
    colour: [u8; 3],
) {
    for (row, bits) in rows.iter().enumerate() {
        for column in 0..5 {
            if bits & (1 << (4 - column)) == 0 {
                continue;
            }
            for sy in 0..scale {
                for sx in 0..scale {
                    put(
                        frame,
                        width,
                        x + column * scale + sx,
                        y + row as i32 * scale + sy,
                        colour,
                    );
                }
            }
        }
    }
}

const FONT: &[(char, [u8; 7])] = &[
    (
        'A',
        [
            0b01110, 0b10001, 0b10001, 0b11111, 0b10001, 0b10001, 0b10001,
        ],
    ),
    (
        'B',
        [
            0b11110, 0b10001, 0b10001, 0b11110, 0b10001, 0b10001, 0b11110,
        ],
    ),
    (
        'C',
        [
            0b01111, 0b10000, 0b10000, 0b10000, 0b10000, 0b10000, 0b01111,
        ],
    ),
    (
        'D',
        [
            0b11110, 0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b11110,
        ],
    ),
    (
        'E',
        [
            0b11111, 0b10000, 0b10000, 0b11110, 0b10000, 0b10000, 0b11111,
        ],
    ),
    (
        'F',
        [
            0b11111, 0b10000, 0b10000, 0b11110, 0b10000, 0b10000, 0b10000,
        ],
    ),
    (
        'G',
        [
            0b01111, 0b10000, 0b10000, 0b10111, 0b10001, 0b10001, 0b01111,
        ],
    ),
    (
        'H',
        [
            0b10001, 0b10001, 0b10001, 0b11111, 0b10001, 0b10001, 0b10001,
        ],
    ),
    (
        'I',
        [
            0b11111, 0b00100, 0b00100, 0b00100, 0b00100, 0b00100, 0b11111,
        ],
    ),
    (
        'J',
        [
            0b00111, 0b00010, 0b00010, 0b00010, 0b10010, 0b10010, 0b01100,
        ],
    ),
    (
        'K',
        [
            0b10001, 0b10010, 0b10100, 0b11000, 0b10100, 0b10010, 0b10001,
        ],
    ),
    (
        'L',
        [
            0b10000, 0b10000, 0b10000, 0b10000, 0b10000, 0b10000, 0b11111,
        ],
    ),
    (
        'M',
        [
            0b10001, 0b11011, 0b10101, 0b10101, 0b10001, 0b10001, 0b10001,
        ],
    ),
    (
        'N',
        [
            0b10001, 0b11001, 0b10101, 0b10011, 0b10001, 0b10001, 0b10001,
        ],
    ),
    (
        'O',
        [
            0b01110, 0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b01110,
        ],
    ),
    (
        'P',
        [
            0b11110, 0b10001, 0b10001, 0b11110, 0b10000, 0b10000, 0b10000,
        ],
    ),
    (
        'Q',
        [
            0b01110, 0b10001, 0b10001, 0b10001, 0b10101, 0b10010, 0b01101,
        ],
    ),
    (
        'R',
        [
            0b11110, 0b10001, 0b10001, 0b11110, 0b10100, 0b10010, 0b10001,
        ],
    ),
    (
        'S',
        [
            0b01111, 0b10000, 0b10000, 0b01110, 0b00001, 0b00001, 0b11110,
        ],
    ),
    (
        'T',
        [
            0b11111, 0b00100, 0b00100, 0b00100, 0b00100, 0b00100, 0b00100,
        ],
    ),
    (
        'U',
        [
            0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b01110,
        ],
    ),
    (
        'V',
        [
            0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b01010, 0b00100,
        ],
    ),
    (
        'W',
        [
            0b10001, 0b10001, 0b10001, 0b10101, 0b10101, 0b10101, 0b01010,
        ],
    ),
    (
        'X',
        [
            0b10001, 0b10001, 0b01010, 0b00100, 0b01010, 0b10001, 0b10001,
        ],
    ),
    (
        'Y',
        [
            0b10001, 0b10001, 0b01010, 0b00100, 0b00100, 0b00100, 0b00100,
        ],
    ),
    (
        'Z',
        [
            0b11111, 0b00001, 0b00010, 0b00100, 0b01000, 0b10000, 0b11111,
        ],
    ),
    (
        '0',
        [
            0b01110, 0b10001, 0b10011, 0b10101, 0b11001, 0b10001, 0b01110,
        ],
    ),
    (
        '1',
        [
            0b00100, 0b01100, 0b00100, 0b00100, 0b00100, 0b00100, 0b01110,
        ],
    ),
    (
        '2',
        [
            0b01110, 0b10001, 0b00001, 0b00010, 0b00100, 0b01000, 0b11111,
        ],
    ),
    (
        '3',
        [
            0b11110, 0b00001, 0b00001, 0b01110, 0b00001, 0b00001, 0b11110,
        ],
    ),
    (
        '4',
        [
            0b00010, 0b00110, 0b01010, 0b10010, 0b11111, 0b00010, 0b00010,
        ],
    ),
    (
        '5',
        [
            0b11111, 0b10000, 0b11110, 0b00001, 0b00001, 0b10001, 0b01110,
        ],
    ),
    (
        '6',
        [
            0b00110, 0b01000, 0b10000, 0b11110, 0b10001, 0b10001, 0b01110,
        ],
    ),
    (
        '7',
        [
            0b11111, 0b00001, 0b00010, 0b00100, 0b01000, 0b01000, 0b01000,
        ],
    ),
    (
        '8',
        [
            0b01110, 0b10001, 0b10001, 0b01110, 0b10001, 0b10001, 0b01110,
        ],
    ),
    (
        '9',
        [
            0b01110, 0b10001, 0b10001, 0b01111, 0b00001, 0b00010, 0b01100,
        ],
    ),
    ('-', [0, 0, 0, 0b11111, 0, 0, 0]),
    ('.', [0, 0, 0, 0, 0, 0b01100, 0b01100]),
    (':', [0, 0b01100, 0b01100, 0, 0b01100, 0b01100, 0]),
    ('/', [0b00001, 0b00010, 0b00100, 0b01000, 0b10000, 0, 0]),
    (' ', [0; 7]),
];

fn glyph(character: char) -> Option<[u8; 7]> {
    let character = character.to_ascii_uppercase();
    FONT.iter()
        .find(|(candidate, _)| *candidate == character)
        .map(|(_, rows)| *rows)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_frame_is_rgb24_at_the_requested_size() {
        let scene = Scene {
            bots: vec![Bot {
                name: "Planner".to_owned(),
                color: "#3b6ea5".to_owned(),
                enabled: true,
                ..Bot::default()
            }],
            ..Scene::default()
        };
        let frame = render(&scene, 320, 180, 0);
        assert_eq!(frame.len(), 320 * 180 * 3);
        assert!(frame.iter().any(|byte| *byte != 0));
    }

    #[test]
    fn a_name_is_upper_cased_and_cut_to_fit() {
        assert_eq!(short_name("a very long bot name", 8), "A VERY L");
    }
}
