//! Mic switch tracking (spec 11.5): `EV_SW / SW_MICROPHONE_INSERT` from
//! `gpio-keys`. Verified polarity: value `1` = mic_on, `0` = mic_off.

use crate::touch::contact::{EV_SW, RawEvent, SW_MICROPHONE_INSERT};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum MicState {
    On,
    Off,
}

impl std::fmt::Display for MicState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            MicState::On => write!(f, "on"),
            MicState::Off => write!(f, "off"),
        }
    }
}

/// Event emitted only on state change (duplicates suppressed, spec 11.5).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MicSwitchEvent {
    pub state: MicState,
    pub ts_ms: u64,
}

#[derive(Debug, Default)]
pub struct MicTracker {
    last: Option<MicState>,
}

impl MicTracker {
    /// Feed raw events (one device); returns change events.
    /// The first observed value establishes the baseline without emitting.
    pub fn process_batch(&mut self, batch: &[RawEvent]) -> Vec<MicSwitchEvent> {
        let mut out = Vec::new();
        for ev in batch {
            if ev.r#type == EV_SW && ev.code == SW_MICROPHONE_INSERT {
                let state = if ev.value != 0 {
                    MicState::On
                } else {
                    MicState::Off
                };
                if self.last != Some(state) {
                    let is_baseline = self.last.is_none();
                    self.last = Some(state);
                    if !is_baseline {
                        out.push(MicSwitchEvent {
                            state,
                            ts_ms: ev.ts_ms,
                        });
                    }
                }
            }
        }
        out
    }

    /// Last known state, if any. Test-only: the daemon reacts to emitted
    /// change events and does not need to query the tracker.
    #[cfg(test)]
    pub fn state(&self) -> Option<MicState> {
        self.last
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::touch::contact::RawEvent;

    fn sw(value: i32, ts: u64) -> RawEvent {
        RawEvent {
            r#type: EV_SW,
            code: SW_MICROPHONE_INSERT,
            value,
            ts_ms: ts,
        }
    }

    #[test]
    fn first_value_is_baseline() {
        let mut t = MicTracker::default();
        let out = t.process_batch(&[sw(1, 10)]);
        assert!(out.is_empty(), "baseline must not emit");
        assert_eq!(t.state(), Some(MicState::On));
    }

    #[test]
    fn transitions_and_duplicate_suppression() {
        let mut t = MicTracker::default();
        let _ = t.process_batch(&[sw(1, 10)]); // baseline on
        let out = t.process_batch(&[sw(0, 50)]);
        assert_eq!(
            out,
            vec![MicSwitchEvent {
                state: MicState::Off,
                ts_ms: 50
            }]
        );
        // Duplicate off: suppressed.
        assert!(t.process_batch(&[sw(0, 60)]).is_empty());
        let out = t.process_batch(&[sw(1, 100)]);
        assert_eq!(
            out,
            vec![MicSwitchEvent {
                state: MicState::On,
                ts_ms: 100
            }]
        );
        assert!(t.process_batch(&[sw(1, 110)]).is_empty());
    }
}
