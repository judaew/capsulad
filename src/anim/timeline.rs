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
    fn seek_index_boundaries() {
        let a = anim();
        let idx_at = |t: f64| seek_index(&a, t / a.total.as_secs_f64() * 100.0);
        assert_eq!(a.frames[idx_at(0.0)].colors[0], [0, 0, 0]);
        assert_eq!(a.frames[idx_at(0.4999)].colors[0], [0, 0, 0]);
        assert_eq!(a.frames[idx_at(0.5)].colors[0], [0x11, 0x11, 0x11]);
        assert_eq!(a.frames[idx_at(1.5)].colors[0], [0x22, 0x22, 0x22]);
        assert_eq!(idx_at(-1.0), 0);
    }
}
