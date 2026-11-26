//! Shared CLI helpers (spec 5.2 `cli`): JSONL formatters, color parsing,
//! device listing.

/// Format a gesture event as a JSON Lines object.
pub fn gesture_json(g: &crate::touch::Gesture) -> String {
    use crate::touch::{Gesture, RotateDir, RotatePhase};

    let obj = match g {
        Gesture::Tap => r#"{"event":"tap"}"#.into(),
        Gesture::DoubleTap => r#"{"event":"double_tap"}"#.into(),
        Gesture::TripleTap => r#"{"event":"triple_tap"}"#.into(),
        Gesture::MultiTap { count } => {
            format!(r#"{{"event":"multi_tap","count":{count}}}"#)
        }
        Gesture::Swipe { direction } => {
            let dir = format!("{direction:?}").to_lowercase();
            format!(r#"{{"event":"swipe","direction":"{dir}"}}"#)
        }
        Gesture::LongPress => r#"{"event":"long_press"}"#.into(),
        Gesture::Rotate {
            phase,
            dir,
            delta_deg,
            total_deg,
        } => {
            let phase = match phase {
                RotatePhase::Start => "start",
                RotatePhase::Move => "move",
                RotatePhase::End => "end",
            };
            let d = match dir {
                RotateDir::Cw => "cw",
                RotateDir::Ccw => "ccw",
            };
            format!(
                r#"{{"event":"rotate","phase":"{phase}","dir":"{d}","delta_deg":{delta:.2},"total_deg":{total:.2}}}"#,
                delta = delta_deg,
                total = total_deg
            )
        }
    };
    obj
}

/// Format a mic switch event as a JSON Lines object.
/// State is emitted as a readable string (user request 2026-11-21):
/// `{"event":"mic","state":"on"}` / `{"event":"mic","state":"off"}`
/// (polarity confirmed on device: value 1 = mic on, 0 = mic off).
pub fn mic_json(ev: &crate::touch::mic::MicSwitchEvent) -> String {
    let s = match ev.state {
        crate::touch::mic::MicState::On => "on",
        crate::touch::mic::MicState::Off => "off",
    };
    format!(r#"{{"event":"mic","state":"{s}"}}"#)
}

/// Parse `RRGGBB` / `#RRGGBB` for CLI color arguments.
pub fn parse_cli_color(s: &str) -> crate::error::CapResult<crate::led::Rgb> {
    crate::anim::model::parse_color(s)
}

/// Human-friendly per-gesture text (touchctl --human).
pub fn gesture_human(g: &crate::touch::Gesture) -> String {
    use crate::touch::Gesture;
    match g {
        Gesture::Tap => "tap".into(),
        Gesture::DoubleTap => "double tap".into(),
        Gesture::TripleTap => "triple tap".into(),
        Gesture::MultiTap { count } => format!("{count}-tap"),
        Gesture::Swipe { direction } => format!("swipe {direction:?}").to_lowercase(),
        Gesture::LongPress => "long press".into(),
        Gesture::Rotate {
            phase,
            dir,
            delta_deg,
            total_deg,
        } => {
            let phase = format!("{phase:?}").to_lowercase();
            format!("rotate {phase} {dir} ({delta_deg:.1}°/step, total {total_deg:.1}°)")
        }
    }
}
