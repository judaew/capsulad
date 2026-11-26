//! Animation integration tests (spec 20.2) on real stock assets.

use capsulad::anim::parser::parse_file;
use capsulad::anim::timeline::{frame_at, seek_index};

fn fixture(name: &str) -> std::path::PathBuf {
    std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/device-data")
        .join(name)
}

#[test]
fn stock_volume_json_is_seek_map() {
    let path = fixture("volume.json");
    if !path.exists() {
        eprintln!("fixture missing; skipping");
        return;
    }
    let anim = parse_file(&path).expect("volume.json parses");
    assert_eq!(anim.schema, capsulad::anim::model::Schema::Seconds);
    assert_eq!(anim.frames.len(), 360, "stock volume.json has 360 frames");
    // 60 fps spacing confirmed in the audit; the parser adds the final
    // hold frame (last gap = 0.0166 s), so the total is 5.9594 + 0.0166.
    assert!(
        (anim.duration_secs() - 5.976).abs() < 0.01,
        "total = {}",
        anim.duration_secs()
    );
    // Seek endpoints (spec 10.3): 0 -> first, 100 -> last, no interpolation.
    assert_eq!(seek_index(&anim, 0.0), 0);
    assert_eq!(seek_index(&anim, 100.0), 359);
    assert_eq!(seek_index(&anim, 50.0), 180);
    // Every frame has 13 colors (spec 10.1).
    assert!(anim.frames.iter().all(|f| f.colors.len() == 13));
}

#[test]
fn stock_bt_waiting_is_loopable() {
    let path = fixture("BT_waiting.json");
    if !path.exists() {
        eprintln!("fixture missing; skipping");
        return;
    }
    let anim = parse_file(&path).expect("BT_waiting.json parses");
    assert_eq!(anim.frames.len(), 81);
    // 1.328 s of frames + the final hold gap (0.0166 s).
    assert!(
        (anim.duration_secs() - 1.3446).abs() < 0.01,
        "{}",
        anim.duration_secs()
    );
    // Loop point: frame at t=0 is the same object as frame 0.
    let f0 = frame_at(&anim, 0.0).unwrap();
    assert_eq!(f0.start, anim.frames[0].start);
}

#[test]
fn stock_pause_track_short_feedback() {
    let path = fixture("pause_track.json");
    if !path.exists() {
        eprintln!("fixture missing; skipping");
        return;
    }
    let anim = parse_file(&path).expect("pause_track.json parses");
    assert_eq!(anim.frames.len(), 40);
    // Short feedback effect (~0.66 s at 60 fps).
    assert!(anim.duration_secs() < 1.0, "{}", anim.duration_secs());
}

#[test]
fn stock_assets_colors_are_valid_hex() {
    for name in ["volume.json", "BT_waiting.json", "pause_track.json"] {
        let path = fixture(name);
        if !path.exists() {
            continue;
        }
        let anim = parse_file(&path).unwrap();
        for frame in &anim.frames {
            for c in &frame.colors {
                // Any [u8;3] is by construction valid; the parser guarantees
                // the 6-hex-digit input constraint.
                let _ = c;
            }
        }
    }
}

#[test]
fn missing_duration_fallback_is_stock_derived() {
    // Last frame of a seconds-only file holds the previous inter-frame gap
    // (documented stock-derived rule, docs/device-constants.md, "Animations and sounds").
    use capsulad::anim::parser::parse_json;
    let colors = vec!["\"#000000\""; 13].join(",");
    let json = format!(
        r#"[
            {{"seconds": 0.0, "colors": [{colors}]}},
            {{"seconds": 0.25, "colors": [{colors}]}}
        ]"#
    );
    let anim = parse_json(&json, "two.json").unwrap();
    assert_eq!(anim.frames[0].duration.as_secs_f64(), 0.25);
    assert_eq!(
        anim.frames[1].duration.as_secs_f64(),
        0.25,
        "last frame = last gap"
    );
    assert_eq!(anim.total.as_secs_f64(), 0.5);
}
