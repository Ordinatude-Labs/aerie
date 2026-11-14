//! The hub scene the orbit draws: the bots and the colours they are drawn in.
//!
//! The same `/window/scene` the broadcast reads feeds the GL window and the desktop's optional
//! offscreen frame. Nothing here reads the hub: the caller fetches the scene and hands it over, so
//! this module stays a plain parser a test can drive without a network or a graphics context.

use serde_json::Value;

/// One bot in the scene.
#[derive(Clone, Debug, PartialEq)]
pub struct Bot {
    /// The name the label uses.
    pub name: String,
    /// The body colour, as linear-ish RGB in the range 0 to 1.
    pub color: [f32; 3],
    /// False when the bot is turned off; it is drawn dimmer.
    pub enabled: bool,
}

/// Reads the bots out of a `/window/scene` answer.
///
/// Endpoints and message bodies are not part of this type, so a scene that carried one could not
/// reach the renderer with it.
#[must_use]
pub fn parse_bots(value: &Value) -> Vec<Bot> {
    value
        .get("bots")
        .and_then(Value::as_array)
        .map(|rows| {
            rows.iter()
                .map(|row| Bot {
                    name: row
                        .get("name")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_owned(),
                    color: parse_colour(
                        row.get("color").and_then(Value::as_str).unwrap_or_default(),
                    ),
                    enabled: row.get("enabled").and_then(Value::as_bool).unwrap_or(true),
                })
                .collect()
        })
        .unwrap_or_default()
}

/// Turns `#rrggbb` into three floats, with the product's default blue when it is not a colour.
#[must_use]
pub fn parse_colour(value: &str) -> [f32; 3] {
    let value = value.trim().strip_prefix('#').unwrap_or(value);
    if value.len() == 6 {
        let red = u8::from_str_radix(&value[0..2], 16).unwrap_or(91);
        let green = u8::from_str_radix(&value[2..4], 16).unwrap_or(110);
        let blue = u8::from_str_radix(&value[4..6], 16).unwrap_or(165);
        return [
            f32::from(red) / 255.0,
            f32::from(green) / 255.0,
            f32::from(blue) / 255.0,
        ];
    }
    [0.36, 0.43, 0.65]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_scene_reads_names_colours_and_switches() {
        let value = serde_json::json!({
            "bots": [
                { "name": "Planner", "color": "#3b6ea5", "enabled": true },
                { "name": "Reviewer", "color": "not a colour", "enabled": false },
                { "name": "Verifier" }
            ]
        });
        let bots = parse_bots(&value);
        assert_eq!(bots.len(), 3);
        assert_eq!(bots[0].name, "Planner");
        assert!(bots[0].enabled);
        assert_eq!(bots[1].color, parse_colour("not a colour"));
        assert!(!bots[1].enabled);
        // A missing switch is on, because a bot the hub did not disable is running.
        assert!(bots[2].enabled);
        assert!(parse_bots(&serde_json::json!({})).is_empty());
    }
}
