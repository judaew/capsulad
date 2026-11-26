//! Coordinate transform (spec 11.2): swap X/Y then invert Y, then normalize
//! against the (swapped) ABS ranges. Pure and unit-tested separately from the
//! device.

use crate::error::{CapError, CapResult};

/// Raw ABS axis ranges as reported by evdev (`AbsInfo`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Axes {
    pub x_min: i32,
    pub x_max: i32,
    pub y_min: i32,
    pub y_max: i32,
}

impl Axes {
    /// Ranges after the swap step: the X axis range comes from raw Y and vice
    /// versa (spec 11.2: "raw X/Y limits must be swapped as well").
    pub fn swapped(&self) -> Axes {
        Axes {
            x_min: self.y_min,
            x_max: self.y_max,
            y_min: self.x_min,
            y_max: self.x_max,
        }
    }

    /// Transformed-space span sizes (normalized 0..1 axes are 1.0).
    pub fn span(&self) -> (f64, f64) {
        let s = self.swapped();
        (
            (s.x_max - s.x_min).max(1) as f64,
            (s.y_max - s.y_min).max(1) as f64,
        )
    }

    /// Panel "radius" in raw post-transform units: half of the dominant span.
    pub fn radius(&self) -> f64 {
        let (sx, sy) = self.span();
        sx.max(sy) / 2.0
    }

    pub fn validate(&self) -> CapResult<()> {
        if self.x_max <= self.x_min || self.y_max <= self.y_min {
            return Err(CapError::Evdev(format!(
                "degenerate ABS ranges: x {}..{} y {}..{}",
                self.x_min, self.x_max, self.y_min, self.y_max
            )));
        }
        Ok(())
    }
}

/// Transform raw touch coordinates to normalized panel space (0..1, 0..1):
/// 1. swap X/Y;
/// 2. invert Y;
/// 3. normalize against the swapped ABS ranges.
pub fn transform_xy(x_raw: i32, y_raw: i32, axes: &Axes) -> (f64, f64) {
    // Step 1: swap.
    let sx = y_raw;
    let sy = x_raw;
    // Step 2+3 with swapped ranges.
    let a = axes.swapped();
    let nx = ((sx - a.x_min) as f64 / (a.x_max - a.x_min).max(1) as f64).clamp(0.0, 1.0);
    let ny = ((sy - a.y_min) as f64 / (a.y_max - a.y_min).max(1) as f64).clamp(0.0, 1.0);
    let ny = 1.0 - ny; // invert Y after normalization
    (nx, ny)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn swap_and_invert_corners() {
        // A square panel: raw X 0..1000, raw Y 0..500 (touch controllers are
        // often transposed relative to the logical panel).
        let axes = Axes {
            x_min: 0,
            x_max: 1000,
            y_min: 0,
            y_max: 500,
        };
        // Raw (x=0, y=0) -> swapped (x=0, y=0) -> normalized (0, 1) after invert.
        let (nx, ny) = transform_xy(0, 0, &axes);
        assert!((nx - 0.0).abs() < 1e-9);
        assert!((ny - 1.0).abs() < 1e-9);
        // Raw (x=1000, y=500) -> swapped (x=500, y=1000) -> (1, 0).
        let (nx, ny) = transform_xy(1000, 500, &axes);
        assert!((nx - 1.0).abs() < 1e-9);
        assert!((ny - 0.0).abs() < 1e-9);
        // Center.
        let (nx, ny) = transform_xy(500, 250, &axes);
        assert!((nx - 0.5).abs() < 1e-9 && (ny - 0.5).abs() < 1e-9);
    }

    #[test]
    fn swapped_ranges_match_axes() {
        let axes = Axes {
            x_min: 10,
            x_max: 550,
            y_min: -20,
            y_max: 600,
        };
        let s = axes.swapped();
        assert_eq!((s.x_min, s.x_max), (axes.y_min, axes.y_max));
        assert_eq!((s.y_min, s.y_max), (axes.x_min, axes.x_max));
    }

    #[test]
    fn non_zero_min_ranges() {
        let axes = Axes {
            x_min: 100,
            x_max: 300,
            y_min: 200,
            y_max: 400,
        };
        let (nx, ny) = transform_xy(200, 300, &axes);
        assert!((nx - 0.5).abs() < 1e-9);
        assert!((ny - 0.5).abs() < 1e-9);
    }

    #[test]
    fn clamp_out_of_range() {
        let axes = Axes {
            x_min: 0,
            x_max: 100,
            y_min: 0,
            y_max: 100,
        };
        let (nx, ny) = transform_xy(-50, 200, &axes);
        assert!((0.0..=1.0).contains(&nx) && (0.0..=1.0).contains(&ny));
    }

    #[test]
    fn degenerate_axes_rejected() {
        let axes = Axes {
            x_min: 0,
            x_max: 0,
            y_min: 0,
            y_max: 100,
        };
        assert!(axes.validate().is_err());
    }
}
