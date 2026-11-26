//! Gamma 2.2 applied at exactly one boundary: logical RGB -> physical
//! brightness (spec 9.4).

/// Precomputed gamma lookup table. `Gamma::new(true)` = identity (disabled).
#[derive(Debug, Clone)]
pub struct Gamma {
    table: [u8; 256],
}

fn compute_byte(input: u8) -> u8 {
    let v = (input as f64) / 255.0;
    let out = 255.0 * v.powf(2.2);
    out.round().clamp(0.0, 255.0) as u8
}

impl Gamma {
    /// `disabled` = `CAPSULA_GAMMA=1`.
    pub fn new(disabled: bool) -> Gamma {
        if disabled {
            let mut g = Gamma { table: [0; 256] };
            for (i, slot) in g.table.iter_mut().enumerate() {
                *slot = i as u8;
            }
            g
        } else {
            let mut g = Gamma { table: [0; 256] };
            for (i, slot) in g.table.iter_mut().enumerate() {
                *slot = compute_byte(i as u8);
            }
            g
        }
    }

    pub fn apply(&self, input: u8) -> u8 {
        self.table[input as usize]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn endpoints_and_monotonic() {
        let g = Gamma::new(false);
        assert_eq!(g.apply(0), 0);
        assert_eq!(g.apply(255), 255);
        let mut prev = g.apply(0);
        for i in 1..=255u8 {
            let cur = g.apply(i);
            assert!(cur >= prev, "gamma must be monotonic at {i}");
            prev = cur;
        }
    }

    #[test]
    fn disabled_is_identity() {
        let g = Gamma::new(true);
        for i in 0..=255u8 {
            assert_eq!(g.apply(i), i);
        }
    }

    #[test]
    fn known_values() {
        // out = round(255 * (v/255)^2.2); check a few stable points.
        let g = Gamma::new(false);
        assert_eq!(g.apply(0), 0);
        assert_eq!(g.apply(255), 255);
        // 128 -> round(255 * 0.5019608^2.2) = 55..56; assert within table bounds
        let v128 = g.apply(128);
        assert!((52..=60).contains(&v128), "gamma(128)={v128}");
        assert_ne!(g.apply(100), 100, "gamma must change mid-range values");
    }
}
