//! Normalized animation model (spec 10.2).

use std::time::Duration;

use crate::error::{CapError, CapResult};
use crate::led::FrameColors;

/// Timing schema found in the stock assets (docs/device-constants.md, "Animations and sounds"):
/// - `Seconds`: frames carry absolute start times (`seconds`), durations are
///   derived from the gap to the next frame;
/// - `DurationOnly`: frames carry only `duration`, start times are cumulative.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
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
    fn timing_validation() {
        assert!(duration_from_f64(0.5, "seconds").is_ok());
        assert!(duration_from_f64(0.0, "seconds").is_ok());
        assert!(duration_from_f64(-0.1, "seconds").is_err());
        assert!(duration_from_f64(f64::NAN, "seconds").is_err());
        assert!(duration_from_f64(f64::INFINITY, "duration").is_err());
    }
}
