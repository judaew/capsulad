//! Progress rendering for the ring segments (spec 9.5).

use crate::led::{FrameColors, Rgb};

pub const WHITE: Rgb = [255, 255, 255];

/// Build a full logical frame with the ring showing `pct` progress.
///
/// Semantics (spec 9.5): 0 = ring off, 100 = all 12 segments fully lit,
/// intermediate = full segments + proportionally dimmed next segment.
/// The top indicator is untouched (kept as provided in `base`).
///
/// `direction`/`offset` live in mapping config, not in the CLI (spec 9.5):
/// - `direction = true`  -> fill clockwise (index 0 -> 11)
/// - `direction = false` -> counter-clockwise (index 11 -> 0)
/// - `offset`            -> first lit segment index (orientation must be
///   verified on hardware; defaults documented in docs/device-constants.md).
pub fn progress_frame(
    pct: f64,
    color: Rgb,
    base: &FrameColors,
    direction: bool,
    offset: usize,
) -> FrameColors {
    let pct = pct.clamp(0.0, 100.0);
    let mut frame = *base;
    if pct <= 0.0 {
        for seg in frame.iter_mut().take(12) {
            *seg = [0, 0, 0];
        }
        return frame;
    }
    let full = (pct / 100.0 * 12.0).floor() as usize; // 0..=12
    let frac = pct / 100.0 * 12.0 - full as f64; // 0..1 fraction into next seg
    for i in 0..12usize {
        let idx = if direction {
            (offset + i) % 12
        } else {
            (offset + 12 - i % 12) % 12
        };
        if i < full {
            frame[idx] = color;
        } else if i == full && frac > 0.0 {
            frame[idx] = dim(color, frac);
        } else {
            frame[idx] = [0, 0, 0];
        }
    }
    frame
}

/// Proportionally dimmed segment color.
pub fn dim(color: Rgb, frac: f64) -> Rgb {
    let f = frac.clamp(0.0, 1.0);
    [
        (color[0] as f64 * f).round() as u8,
        (color[1] as f64 * f).round() as u8,
        (color[2] as f64 * f).round() as u8,
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn base() -> FrameColors {
        let mut f: FrameColors = [[0u8; 3]; 13];
        f[12] = [9, 9, 9]; // top marker must never be touched
        f
    }

    #[test]
    fn progress_endpoints() {
        let b = base();
        let f0 = progress_frame(0.0, WHITE, &b, true, 0);
        for seg in f0.iter().take(12) {
            assert_eq!(*seg, [0, 0, 0]);
        }
        assert_eq!(f0[12], [9, 9, 9], "top untouched");
        let f100 = progress_frame(100.0, WHITE, &b, true, 0);
        for seg in f100.iter().take(12) {
            assert_eq!(*seg, WHITE);
        }
        assert_eq!(f100[12], [9, 9, 9]);
    }

    #[test]
    fn progress_50_and_25() {
        let b = base();
        let f = progress_frame(50.0, WHITE, &b, true, 0);
        assert_eq!(f[0], WHITE);
        assert_eq!(f[5], WHITE);
        assert_eq!(f[6], [0, 0, 0], "6/12 = full 6 segments, rest off");
        let f = progress_frame(25.0, WHITE, &b, true, 0);
        assert_eq!(f[0], WHITE);
        assert_eq!(f[1], WHITE);
        assert_eq!(f[2], WHITE);
        assert_eq!(f[3], [0, 0, 0], "25% = exactly 3 segments");
        let f = progress_frame(26.0, WHITE, &b, true, 0);
        assert_eq!(f[0], WHITE);
        assert_eq!(f[1], WHITE);
        assert_eq!(f[2], WHITE);
        assert_eq!(f[3], dim(WHITE, 0.12), "partially lit next segment");
        assert!(f[3][0] > 0 && f[3][0] < 255);
    }

    #[test]
    fn progress_clamps() {
        let b = base();
        let f = progress_frame(150.0, WHITE, &b, true, 0);
        assert_eq!(f[11], WHITE);
        let f = progress_frame(-5.0, WHITE, &b, true, 0);
        assert_eq!(f[0], [0, 0, 0]);
    }

    #[test]
    fn ccw_direction_and_offset() {
        let b = base();
        let f = progress_frame(50.0, WHITE, &b, false, 3);
        // CCW from offset 3: 6 filled segments at indices 3, 2, 1, 0, 11, 10.
        assert_eq!(f[3], WHITE);
        assert_eq!(f[2], WHITE);
        assert_eq!(f[1], WHITE);
        assert_eq!(f[0], WHITE);
        assert_eq!(f[11], WHITE);
        assert_eq!(f[10], WHITE);
        assert_eq!(f[4], [0, 0, 0]);
    }

    #[test]
    fn dim_proportional() {
        assert_eq!(dim(WHITE, 0.5), [128, 128, 128]);
        assert_eq!(dim(WHITE, 0.0), [0, 0, 0]);
        assert_eq!(dim(WHITE, 1.0), WHITE);
    }
}
