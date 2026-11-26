//! Vendor channel mapping (spec 9.3). The permutation is **device-verified**
//! (2026-11-20 on-device probing, see docs/device-constants.md, "LED ring"):
//!
//! - sysfs names are 1-based (`led1..led39`), so channel `N` writes to
//!   `led{N+1}` (handled by `SysfsSink`, not here);
//! - channels form 13 consecutive RGB triples: triples 0..11 are the ring
//!   segments, triple 12 (channels 36..38) is the top indicator;
//! - inside a **ring** triple the physical order is **G, R, B** (device test
//!   2026-11-21: ring `ff0000` lit green and `00ff00` lit red, `0000ff`/
//!   `ffffff`/`ffff00` neutral, `00ffff` -> magenta, `ff00ff` -> cyan —
//!   exactly an R<->G swap; see docs/device-constants.md, "LED ring");
//! - inside the **top** triple the order is R, G, B (device test 2026-11-21:
//!   top ff0000/00ff00/0000ff all correct);
//! - triple 0 sits at **9 o'clock**, so the table rotates the logical index
//!   to put logical segment 0 at **12 o'clock** (`RING_OFFSET_TRIPLES`).

use crate::error::{CapError, CapResult};
use crate::led::gamma::Gamma;

pub const PHYSICAL_CHANNELS: usize = 39;
pub const GROUPS: usize = 13;
pub const RING_GROUPS: usize = 12;

/// Ring geometry (spec 9.5). Physical triple 0 is at 9 o'clock (verified).
/// The only unverified bit is the direction in which triple indices advance
/// around the ring. CW assumed (clockwise when viewed from above), which
/// puts 12 o'clock at physical triple 3. If `ledctl progress 25` lights the
/// wrong arc (fills toward 9 o'clock instead of 3), flip `RING_STEP_CW`
/// to `false` — this is the single switch for the whole ring direction.
pub const RING_STEP_CW: bool = true;

/// `logical_to_physical[g]` = physical channels of the R, G, B components of
/// logical group `g`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LedMap {
    pub logical_to_physical: [[usize; 3]; GROUPS],
}

impl LedMap {
    /// `plain`: group `g` = channels `[3g, 3g+1, 3g+2]` without rotation.
    /// Same physical layout as the verified vendor mapping; kept as the
    /// un-rotated base for tests and the rotation math below.
    pub fn plain() -> LedMap {
        let mut m = [[0usize; 3]; GROUPS];
        for (g, slot) in m.iter_mut().enumerate() {
            slot[0] = 3 * g;
            slot[1] = 3 * g + 1;
            slot[2] = 3 * g + 2;
        }
        LedMap {
            logical_to_physical: m,
        }
    }

    /// Physical triple index (0..12) for a logical ring segment (0..11):
    /// logical 0 = 12 o'clock, fill runs clockwise over logical order.
    /// CW advance: triple 0 at 9:00 → triple 3 at 12:00, +1 per logical step.
    /// CCW advance: triple 0 at 9:00 → triple 9 at 12:00, −1 per logical step.
    fn physical_triple(logical: usize) -> usize {
        debug_assert!(logical < RING_GROUPS);
        if RING_STEP_CW {
            (logical + 3) % RING_GROUPS
        } else {
            (RING_GROUPS + 9 - logical) % RING_GROUPS
        }
    }

    /// `vendor`: the verified physical permutation (spec 9.3). Logical group
    /// `g` (0..11 = ring segments clockwise from 12 o'clock, 12 = top)
    /// maps onto the device-verified RGB triples. Always valid.
    ///
    /// Ring triples are physically `G, R, B` (2026-11-21 device test), so the
    /// first two component channels are swapped here; the top triple is
    /// `R, G, B` and stays in natural order.
    pub fn vendor() -> LedMap {
        let mut m = [[0usize; 3]; GROUPS];
        for (g, slot) in m.iter_mut().enumerate().take(RING_GROUPS) {
            let t = Self::physical_triple(g);
            // Physical ring triple layout: G, R, B.
            *slot = [3 * t + 1, 3 * t, 3 * t + 2];
        }
        m[12] = [36, 37, 38]; // top indicator triple (12 o'clock, verified)
        LedMap {
            logical_to_physical: m,
        }
    }

    /// Validate: all indices unique, in 0..38, full coverage of 39 channels
    /// exactly once (spec 9.3).
    pub fn validate(&self) -> CapResult<()> {
        let mut seen = [false; PHYSICAL_CHANNELS];
        for (g, slot) in self.logical_to_physical.iter().enumerate() {
            for (comp, &idx) in slot.iter().enumerate() {
                if idx >= PHYSICAL_CHANNELS {
                    return Err(CapError::Led(format!(
                        "mapping group {g} component {comp}: channel {idx} out of range"
                    )));
                }
                if seen[idx] {
                    return Err(CapError::Led(format!(
                        "mapping group {g} component {comp}: channel {idx} used twice"
                    )));
                }
                seen[idx] = true;
            }
        }
        if seen.iter().any(|&s| !s) {
            return Err(CapError::Led(
                "mapping does not cover all 39 channels".into(),
            ));
        }
        Ok(())
    }

    /// Physical brightness vector for one logical frame, with gamma applied
    /// at this single boundary (spec 9.4). `gamma` = None disables it.
    pub fn physical_bytes(
        &self,
        frame: &crate::led::FrameColors,
        gamma: &Gamma,
    ) -> [u8; PHYSICAL_CHANNELS] {
        let mut out = [0u8; PHYSICAL_CHANNELS];
        for (g, slot) in self.logical_to_physical.iter().enumerate() {
            let rgb = frame[g];
            for (comp, &idx) in slot.iter().enumerate() {
                out[idx] = gamma.apply(rgb[comp]);
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plain_map_is_valid() {
        let m = LedMap::plain();
        m.validate().unwrap();
        assert_eq!(m.logical_to_physical[0], [0, 1, 2]);
        assert_eq!(m.logical_to_physical[12], [36, 37, 38]);
    }

    #[test]
    fn custom_map_full_coverage() {
        // A permutation built from plain by rotating channels 0..39 by 1:
        let mut m = LedMap::plain();
        for slot in m.logical_to_physical.iter_mut() {
            for idx in slot.iter_mut() {
                *idx = (*idx + 1) % PHYSICAL_CHANNELS;
            }
        }
        m.validate().unwrap();
    }

    #[test]
    fn bad_maps_rejected() {
        let mut m = LedMap::plain();
        m.logical_to_physical[12] = [0, 1, 2]; // duplicates group 0
        assert!(m.validate().is_err());
        let mut m = LedMap::plain();
        m.logical_to_physical[0] = [0, 1, 39]; // out of range
        assert!(m.validate().is_err());
    }

    #[test]
    fn vendor_map_is_verified_and_valid() {
        let m = LedMap::vendor();
        m.validate().unwrap();
        // Top = the last triple (channels 36..38), device-verified.
        assert_eq!(m.logical_to_physical[12], [36, 37, 38]);
        // Logical segment 0 (12 o'clock) must be a full GRB triple of the
        // physical ring, never the top triple.
        let seg0 = m.logical_to_physical[0];
        assert_eq!(
            seg0,
            [10, 9, 11],
            "CW assumption: physical triple 3, GRB order"
        );
        // All ring triples are consecutive G,R,B triples (device-verified
        // 2026-11-21: ring channel order is swapped vs the top triple).
        for slot in m.logical_to_physical.iter().take(12) {
            let t = slot[1] / 3;
            assert_eq!(slot, &[3 * t + 1, 3 * t, 3 * t + 2]);
            assert!(slot[0] < 36, "ring triples must stay in the ring block");
        }
    }

    #[test]
    fn vendor_rotation_places_12_oclock_adjacent_to_fill() {
        // Logical order 0,1,2... must walk over consecutive physical triples
        // (clockwise fill from 12 o'clock).
        let m = LedMap::vendor();
        let t0 = m.logical_to_physical[0][1] / 3;
        let t1 = m.logical_to_physical[1][1] / 3;
        let t2 = m.logical_to_physical[2][1] / 3;
        assert_eq!((t0, t1, t2), (3, 4, 5));
    }

    #[test]
    fn physical_bytes_applies_gamma_at_boundary() {
        let m = LedMap::plain();
        let g = Gamma::new(false);
        let mut frame: crate::led::FrameColors = [[0u8; 3]; 13];
        frame[0] = [255, 128, 0];
        let phys = m.physical_bytes(&frame, &g);
        assert_eq!(phys[0], Gamma::new(false).apply(255));
        assert_eq!(phys[2], 0);
        assert_eq!(phys[3], 0);
    }
}
