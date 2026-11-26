//! Timeline seek (spec 10.3): no RGB interpolation, exact frame lookup.

use crate::anim::model::Animation;

/// Frame with the largest `start <= t`; 100% returns the last frame.
/// `pct` is clamped to 0..100.
pub fn seek_index(anim: &Animation, pct: f64) -> usize {
    let pct = pct.clamp(0.0, 100.0);
    let t = anim.total.as_secs_f64() * pct / 100.0;
    if anim.frames.is_empty() {
        return 0;
    }
    // Frame with max start <= t; on ties (zero-gap shouldn't happen, but be
    // deterministic) pick the last one.
    let mut idx = 0usize;
    for (i, f) in anim.frames.iter().enumerate() {
        if f.start.as_secs_f64() <= t + f64::EPSILON {
            idx = i;
        } else {
            break;
        }
    }
    idx
}

/// Frame at a concrete timeline position in seconds (used by the volume
/// seek-mapped effect).
pub fn frame_at(anim: &Animation, t_secs: f64) -> Option<&crate::anim::model::Frame> {
    let mut found = None;
    for f in &anim.frames {
        if f.start.as_secs_f64() <= t_secs + f64::EPSILON {
            found = Some(f);
        } else {
            break;
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::anim::parser::parse_json;

    fn anim() -> Animation {
        parse_json(
            r##"[
            {"seconds": 0.0, "colors": ["#000000","#000000","#000000","#000000","#000000","#000000","#000000","#000000","#000000","#000000","#000000","#000000","#000000"]},
            {"seconds": 0.5, "colors": ["#111111","#000000","#000000","#000000","#000000","#000000","#000000","#000000","#000000","#000000","#000000","#000000","#000000"]},
            {"seconds": 1.0, "colors": ["#222222","#000000","#000000","#000000","#000000","#000000","#000000","#000000","#000000","#000000","#000000","#000000","#000000"]}
        ]"##,
            "seek.json",
        )
        .unwrap()
    }

    #[test]
    fn frame_at_boundaries() {
        let a = anim();
        assert_eq!(frame_at(&a, 0.0).unwrap().colors[0], [0, 0, 0]);
        assert_eq!(frame_at(&a, 0.4999).unwrap().colors[0], [0, 0, 0]);
        assert_eq!(frame_at(&a, 0.5).unwrap().colors[0], [0x11, 0x11, 0x11]);
        assert_eq!(frame_at(&a, 1.5).unwrap().colors[0], [0x22, 0x22, 0x22]);
        assert!(frame_at(&a, -1.0).is_none());
    }
}
