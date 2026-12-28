//! Scale the whole desktop layout, including hit targets, relative to the display DPI.
use slint::winit_030::winit::event::MouseScrollDelta;

pub(super) const DEFAULT: i32 = 100;
const RANGE: std::ops::RangeInclusive<i32> = 70..=200;

pub(super) fn key_zoom(key: &str, percent: i32) -> Option<i32> {
    match key {
        "+" | "=" => Some(percent + 10),
        "-" | "_" => Some(percent - 10),
        "0" => Some(DEFAULT),
        _ => None,
    }
}

pub(super) fn wheel_zoom(delta: &MouseScrollDelta, remainder: &mut f64) -> i32 {
    // A trackpad emits many small deltas for a single gesture.
    *remainder += match delta {
        MouseScrollDelta::LineDelta(_, y) => f64::from(*y),
        MouseScrollDelta::PixelDelta(point) => point.y / 60.0,
    };
    let steps = remainder.trunc().clamp(-3.0, 3.0) as i32;
    *remainder = remainder.fract();
    steps * 10
}

pub(super) fn bounded(percent: i32) -> i32 {
    percent.clamp(*RANGE.start(), *RANGE.end())
}

pub(super) fn load(path: &std::path::Path) -> i32 {
    std::fs::read_to_string(path)
        .ok()
        .and_then(|text| text.trim().parse::<i32>().ok())
        .filter(|value| RANGE.contains(value))
        .unwrap_or(DEFAULT)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn restores_only_valid_preferences() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("zoom");
        assert_eq!(load(&path), DEFAULT);
        for (saved, expected) in [
            ("90", 90),
            ("200", 200),
            ("0", DEFAULT),
            ("invalid", DEFAULT),
        ] {
            std::fs::write(&path, saved).unwrap();
            assert_eq!(load(&path), expected);
        }
        assert_eq!(bounded(60), 70);
        assert_eq!(bounded(210), 200);
    }

    #[test]
    fn shortcuts_leave_editing_keys_alone() {
        assert_eq!(key_zoom("=", 100), Some(110));
        assert_eq!(key_zoom("+", 110), Some(120));
        assert_eq!(key_zoom("-", 110), Some(100));
        assert_eq!(key_zoom("0", 170), Some(100));
        assert_eq!(key_zoom("v", 100), None);
    }

    #[test]
    fn wheel_accumulates_fractional_steps() {
        let mut rest = 0.;
        let half = MouseScrollDelta::LineDelta(0., 0.5);
        assert_eq!(wheel_zoom(&half, &mut rest), 0);
        assert_eq!(wheel_zoom(&half, &mut rest), 10);
        assert_eq!(
            wheel_zoom(&MouseScrollDelta::LineDelta(0., -1.), &mut rest),
            -10
        );
    }
}
