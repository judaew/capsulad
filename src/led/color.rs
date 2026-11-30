//! Color parsing and formatting for CLI arguments and animation assets.
//!
//! Colors belong to the LED subsystem: `Rgb` is defined in [`crate::led`], so
//! both the parser and the formatter live next to it.

use crate::error::{CapError, CapResult};
use crate::led::Rgb;

/// Parse one `#RRGGBB` / `RRGGBB` color (spec 10.1: exactly six hex digits).
pub fn parse_color(s: &str) -> CapResult<Rgb> {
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
pub fn format_color(rgb: Rgb) -> String {
    format!("#{:02x}{:02x}{:02x}", rgb[0], rgb[1], rgb[2])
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
}
