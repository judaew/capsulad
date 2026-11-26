//! Normalized animation model (spec 10.2).

use std::time::Duration;

use crate::error::{CapError, CapResult};
use crate::led::FrameColors;

/// Timing schema found in the stock assets (docs/device-constants.md, "Animations and sounds"):
/// - `Seconds`: frames carry absolute start times (`seconds`), durations are
///   derived from the gap to the next frame;
/// - `DurationOnly`: frames carry only `duration`, start times are cumulative.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Schema {
    Seconds,
    DurationOnly,
}

/// One normalized frame: visible from `start` for `duration`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Frame {
    pub start: Duration,
    pub duration: Duration,
    pub colors: FrameColors,
}

#[derive(Debug, Clone)]
pub struct Animation {
    /// File stem, e.g. `BT_waiting`.
    pub name: String,
    pub frames: Vec<Frame>,
    pub total: Duration,
    pub schema: Schema,
}

impl Animation {
    pub fn duration_secs(&self) -> f64 {
        self.total.as_secs_f64()
    }
}

/// Parse one `#RRGGBB` / `RRGGBB` color (spec 10.1: exactly six hex digits).
pub fn parse_color(s: &str) -> CapResult<[u8; 3]> {
    let t = s.strip_prefix('#').unwrap_or(s);
    if t.len() != 6 || !t.chars().all(|c| c.is_ascii_hexdigit()) {
        return Err(CapError::InvalidAsset(
            "color".into(),
            format!("expected 6 hex digits, got '{s}'"),
        ));
    }
    let v = u32::from_str_radix(t, 16).unwrap_or(0);
    Ok([(v >> 16) as u8, (v >> 8) as u8, v as u8])
}

/// Color formatting used by CLI JSON Lines output (`#RRGGBB`).
pub fn format_color(rgb: [u8; 3]) -> String {
    format!("#{:02x}{:02x}{:02x}", rgb[0], rgb[1], rgb[2])
}

/// Validate finite non-negative timing values (spec 10.2 rule 6).
pub fn check_timing_f64(value: f64, field: &str) -> CapResult<()> {
    if !value.is_finite() {
        return Err(CapError::InvalidAsset(field.into(), "not finite".into()));
    }
    if value < 0.0 {
        return Err(CapError::InvalidAsset(field.into(), "negative".into()));
    }
    Ok(())
}

pub fn duration_from_f64(value: f64, field: &str) -> CapResult<Duration> {
    check_timing_f64(value, field)?;
    Ok(Duration::from_secs_f64(value))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn color_parsing() {
        assert_eq!(parse_color("#ff00ff").unwrap(), [255, 0, 255]);
        assert_eq!(parse_color("00ff00").unwrap(), [0, 255, 0]);
        assert_eq!(parse_color("#123abc").unwrap(), [0x12, 0x3a, 0xbc]);
        assert!(parse_color("#fff").is_err());
        assert!(parse_color("#1234567").is_err());
        assert!(parse_color("zzzzzz").is_err());
        assert!(parse_color("").is_err());
    }

    #[test]
    fn color_formatting_roundtrip() {
        let c = parse_color("#a1B2c3").unwrap();
        assert_eq!(format_color(c), "#a1b2c3");
    }

    #[test]
    fn timing_validation() {
        assert!(duration_from_f64(0.5, "seconds").is_ok());
        assert!(duration_from_f64(0.0, "seconds").is_ok());
        assert!(duration_from_f64(-0.1, "seconds").is_err());
        assert!(duration_from_f64(f64::NAN, "seconds").is_err());
        assert!(duration_from_f64(f64::INFINITY, "duration").is_err());
    }
}
