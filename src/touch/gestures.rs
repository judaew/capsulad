//! Gesture types and config shared by the daemon and CLI.
//!
//! Recognition itself lives in [`crate::touch::SessionTracker`],
//! which works directly on raw evdev frames (see the 2026-11-23 capture-driven
//! rewrite). Panel geometry thresholds are derived from the discovered axes;
//! directions are device constants, not config.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Direction {
    Left,
    Right,
    Up,
    Down,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum RotateDir {
    Cw,
    Ccw,
}

impl std::fmt::Display for RotateDir {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            RotateDir::Cw => write!(f, "cw"),
            RotateDir::Ccw => write!(f, "ccw"),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum RotatePhase {
    Start,
    Move,
    End,
}

#[derive(Debug, Clone, Copy, PartialEq)]
#[non_exhaustive]
pub enum Gesture {
    Tap,
    DoubleTap,
    TripleTap,
    MultiTap {
        count: u32,
    },
    Swipe {
        direction: Direction,
    },
    LongPress,
    Rotate {
        phase: RotatePhase,
        dir: RotateDir,
        delta_deg: f64,
        total_deg: f64,
    },
}

impl Gesture {
    pub fn kind(&self) -> &'static str {
        match self {
            Gesture::Tap => "tap",
            Gesture::DoubleTap => "double_tap",
            Gesture::TripleTap => "triple_tap",
            Gesture::MultiTap { .. } => "multi_tap",
            Gesture::Swipe { .. } => "swipe",
            Gesture::LongPress => "long_press",
            Gesture::Rotate { .. } => "rotate",
        }
    }
}

/// Inner radius of the rotation ring as a fraction of panel radius.
/// 0.36 * 275 px = 99 px ≈ 1 cm radius (2 cm diameter on the ~5.5 cm panel).
/// The previous 0.6 R (3.3 cm) swallowed circular gestures whose finger
/// wandered toward the middle; real taps in the captures stay at r <= 92 px.
const CENTER_ZONE_RATIO: f64 = 0.36;

/// Physical panel span used for gesture calibration: the active area is
/// ~5.5 cm across and the captured `ABS` span is 550 units (~100 px/cm).
const PANEL_SPAN_CM: f64 = 5.5;
/// A swipe must be at least this long; shorter moves are not deliberate
/// swipes even when the caller lowers the config thresholds.
const SWIPE_MIN_CM: f64 = 2.0;

/// Minimum swipe chord in panel px: the configured percentage/floor, but
/// never less than 2 cm on the discovered panel span.
fn swipe_threshold(cfg: &crate::config::Config, radius: f64) -> f64 {
    let two_cm = 2.0 * radius * (SWIPE_MIN_CM / PANEL_SPAN_CM);
    cfg.swipe_min_px
        .max(radius * cfg.swipe_pct / 100.0)
        .max(two_cm)
}

/// Thresholds (spec 8.4 / 11.4). Panel geometry (`swipe_threshold`,
/// `center`) is in post-transform raw panel units.
#[derive(Debug, Clone)]
pub struct GestureConfig {
    pub tap_ms: u64,
    pub long_ms: u64,
    pub double_ms: u64,
    pub tap_noise_ms: u64,
    /// max(SWIPE_MIN_PX, panel_radius * SWIPE_PCT / 100, 2 cm) in panel px.
    pub swipe_threshold: f64,
    /// Panel center in panel px (spans/2).
    pub center: (f64, f64),
    /// Minimum distance from the center for rotation to engage (panel px):
    /// rotation happens on the outer ring, taps/swipes live inside the
    /// ~2 cm center zone (see `CENTER_ZONE_RATIO`).
    pub rot_min_ring_dist: f64,
    pub rot_min_deg: f64,
    pub rot_step_deg: f64,
}

impl GestureConfig {
    /// Defaults for a round panel of `radius` px centered at (r, r).
    pub fn for_radius(cfg: &crate::config::Config, radius: f64) -> Self {
        GestureConfig {
            tap_ms: cfg.tap_ms,
            long_ms: cfg.long_ms,
            double_ms: cfg.double_ms,
            tap_noise_ms: cfg.tap_noise_ms,
            swipe_threshold: swipe_threshold(cfg, radius),
            center: (radius, radius),
            rot_min_ring_dist: radius * CENTER_ZONE_RATIO,
            rot_min_deg: cfg.rot_min_deg,
            rot_step_deg: cfg.rot_step_deg,
        }
    }

    pub fn from_axes(
        cfg: &crate::config::Config,
        axes: Option<&crate::touch::transform::Axes>,
    ) -> Self {
        match axes {
            Some(a) => {
                let s = a.swapped();
                let sx = (s.x_max - s.x_min).max(1) as f64;
                let sy = (s.y_max - s.y_min).max(1) as f64;
                let radius = sx.max(sy) / 2.0;
                GestureConfig {
                    swipe_threshold: swipe_threshold(cfg, radius),
                    center: (sx / 2.0, sy / 2.0),
                    rot_min_ring_dist: radius * CENTER_ZONE_RATIO,
                    tap_ms: cfg.tap_ms,
                    long_ms: cfg.long_ms,
                    double_ms: cfg.double_ms,
                    tap_noise_ms: cfg.tap_noise_ms,
                    rot_min_deg: cfg.rot_min_deg,
                    rot_step_deg: cfg.rot_step_deg,
                }
            }
            None => Self::for_radius(cfg, 275.0),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;

    #[test]
    fn swipe_threshold_is_at_least_two_cm() {
        // 550-unit / 5.5 cm panel: radius 275 px, 100 px/cm, so 2 cm = 200 px.
        let cfg = Config {
            swipe_pct: 0.0,
            swipe_min_px: 0.0,
            ..Config::default()
        };
        assert_eq!(swipe_threshold(&cfg, 275.0), 200.0);
        // Scales with the discovered panel axes.
        assert_eq!(swipe_threshold(&cfg, 550.0), 400.0);
        // Config can only raise the physical floor.
        let raised = Config {
            swipe_min_px: 250.0,
            ..cfg
        };
        assert_eq!(swipe_threshold(&raised, 275.0), 250.0);
    }
}
