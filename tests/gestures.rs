//! Gesture integration tests (spec 20.3): synthetic raw event streams fed
//! through the shared TouchPipeline (device == file == test path).

use capsulad::config::Config;
use capsulad::touch::contact::{
    RawEvent, ABS_MT_POSITION_X, ABS_MT_POSITION_Y, ABS_MT_TRACKING_ID, BTN_TOUCH, EV_ABS, EV_KEY,
    EV_SYN, SYN_REPORT,
};
use capsulad::touch::device::{feed_raw_events, TouchPipeline, TouchStreamEvent};
use capsulad::touch::gestures::{Direction, Gesture, RotatePhase};

fn ev(t: u16, c: u16, v: i32, ts: u64) -> RawEvent {
    RawEvent {
        r#type: t,
        code: c,
        value: v,
        ts_ms: ts,
    }
}

fn frame(ts: u64, events: &[(u16, u16, i32)]) -> Vec<RawEvent> {
    let mut out: Vec<RawEvent> = events.iter().map(|&(t, c, v)| ev(t, c, v, ts)).collect();
    out.push(ev(EV_SYN, SYN_REPORT, 0, ts));
    out
}

fn mt_frame(ts: u64, id: i32, raw_x: i32, raw_y: i32) -> Vec<RawEvent> {
    frame(
        ts,
        &[
            (EV_ABS, ABS_MT_TRACKING_ID, id),
            (EV_ABS, ABS_MT_POSITION_X, raw_x),
            (EV_ABS, ABS_MT_POSITION_Y, raw_y),
        ],
    )
}

fn gestures(events: Vec<TouchStreamEvent>) -> Vec<Gesture> {
    events
        .into_iter()
        .filter_map(|e| match e {
            TouchStreamEvent::Gesture(g) => Some(g),
            _ => None,
        })
        .collect()
}

fn tap_stream(down_ts: u64, up_ts: u64) -> Vec<RawEvent> {
    vec![
        ev(EV_KEY, BTN_TOUCH, 1, down_ts),
        ev(EV_SYN, SYN_REPORT, 0, down_ts),
        ev(EV_KEY, BTN_TOUCH, 0, up_ts),
        ev(EV_SYN, SYN_REPORT, 0, up_ts),
    ]
}

fn collect(pipeline: &mut TouchPipeline, events: &[RawEvent]) -> Vec<Gesture> {
    gestures(feed_raw_events(pipeline, events))
}

#[test]
fn tap_boundaries_through_pipeline() {
    let cfg = Config::default(); // tap 350, noise 5, double 700
                                 // 4 ms contact: dropped by the noise filter. Device captures show real
                                 // taps as short as 8 ms, so the noise gate is 5 ms.
    let mut p = TouchPipeline::new(&cfg, None);
    assert!(collect(&mut p, &tap_stream(1000, 1004)).is_empty());
    // 350 ms exactly: tap (boundary inclusive, spec 11.4).
    let mut p = TouchPipeline::new(&cfg, None);
    let out = collect(&mut p, &tap_stream(1000, 1350));
    assert_eq!(out, vec![Gesture::Tap]);
    // 351 ms: not a tap, not a long press (no tick source past the contact).
    let mut p = TouchPipeline::new(&cfg, None);
    assert!(collect(&mut p, &tap_stream(1000, 1351)).is_empty());
}

#[test]
fn double_tap_stream() {
    let cfg = Config::default();
    let mut p = TouchPipeline::new(&cfg, None);
    // Device capture: deliberate taps are >= 187 ms apart; panel churn inside
    // one touch is <= 148 ms. 300 ms start spacing = 200 ms release gap.
    let mut events = tap_stream(1000, 1100);
    events.extend(tap_stream(1300, 1400));
    let out = collect(&mut p, &events);
    assert_eq!(out, vec![Gesture::DoubleTap]);
}

#[test]
fn slow_live_double_tap_stream() {
    let cfg = Config::default();
    let mut p = TouchPipeline::new(&cfg, None);
    // Live capture 2026-11-24 (olivine): first tap 0..17 ms, second 559..569 ms.
    // The old 400 ms window emitted two `Tap`s (two pauses) instead of one
    // `DoubleTap` (play).
    let mut events = tap_stream(1000, 1017);
    events.extend(tap_stream(1559, 1569));
    assert_eq!(collect(&mut p, &events), vec![Gesture::DoubleTap]);
}

#[test]
fn fast_double_tap_inside_one_joined_session() {
    let cfg = Config::default();
    let mut p = TouchPipeline::new(&cfg, None);
    // Live capture 2026-11-24 (olivine, double_tap_live_03): two presses 128 ms
    // apart (release→press), joined into one 191 ms session by JOIN_MS=160.
    // Before press counting this was emitted as a single `Tap` (one pause).
    let mut events = tap_stream(1000, 1010);
    events.extend(tap_stream(1138, 1148));
    assert_eq!(collect(&mut p, &events), vec![Gesture::DoubleTap]);
}

#[test]
fn tap_repeat_gap_boundary() {
    let cfg = Config::default();
    // 99 ms release→press is churn inside one physical tap (panel: 14..20 ms,
    // but well below the 100 ms rule) — must stay a single Tap.
    let mut p = TouchPipeline::new(&cfg, None);
    let mut events = tap_stream(1000, 1010);
    events.extend(tap_stream(1109, 1119));
    assert_eq!(collect(&mut p, &events), vec![Gesture::Tap]);

    // 100 ms is inclusive: a deliberate fast double tap.
    let mut p = TouchPipeline::new(&cfg, None);
    let mut events = tap_stream(1000, 1010);
    events.extend(tap_stream(1110, 1120));
    assert_eq!(collect(&mut p, &events), vec![Gesture::DoubleTap]);
}

#[test]
fn panel_churn_is_not_counted_as_multiple_taps() {
    let cfg = Config::default();
    let mut p = TouchPipeline::new(&cfg, None);
    // Tracking-id churn: one contact released/reissued every 20 ms. All gaps
    // are < TAP_REPEAT_GAP_MS, so the joined session stays a single Tap.
    let events = vec![
        ev(EV_KEY, BTN_TOUCH, 1, 1000),
        ev(EV_SYN, SYN_REPORT, 0, 1000),
        ev(EV_KEY, BTN_TOUCH, 0, 1020),
        ev(EV_SYN, SYN_REPORT, 0, 1020),
        ev(EV_KEY, BTN_TOUCH, 1, 1040),
        ev(EV_SYN, SYN_REPORT, 0, 1040),
        ev(EV_KEY, BTN_TOUCH, 0, 1060),
        ev(EV_SYN, SYN_REPORT, 0, 1060),
    ];
    assert_eq!(collect(&mut p, &events), vec![Gesture::Tap]);
}

#[test]
fn three_fast_presses_in_one_session() {
    let cfg = Config::default();
    let mut p = TouchPipeline::new(&cfg, None);
    let mut events = Vec::new();
    for i in 0..3 {
        let base = 1000 + i * 138;
        events.extend(tap_stream(base, base + 10));
    }
    assert_eq!(collect(&mut p, &events), vec![Gesture::TripleTap]);
}

#[test]
fn triple_tap_and_multi() {
    let cfg = Config::default();
    let mut p = TouchPipeline::new(&cfg, None);
    let mut events = Vec::new();
    for i in 0..3 {
        let base = 1000 + i * 300;
        events.extend(tap_stream(base, base + 80));
    }
    assert_eq!(collect(&mut p, &events), vec![Gesture::TripleTap]);

    let mut p = TouchPipeline::new(&cfg, None);
    let mut events = Vec::new();
    for i in 0..4 {
        let base = 1000 + i * 300;
        events.extend(tap_stream(base, base + 80));
    }
    assert_eq!(
        collect(&mut p, &events),
        vec![Gesture::MultiTap { count: 4 }]
    );
}

#[test]
fn mic_switch_stream() {
    use capsulad::touch::contact::EV_SW;
    use capsulad::touch::contact::SW_MICROPHONE_INSERT;
    let cfg = Config::default();
    let mut p = TouchPipeline::new(&cfg, None);
    // Baseline on.
    let out = feed_raw_events(
        &mut p,
        &[
            ev(EV_SW, SW_MICROPHONE_INSERT, 1, 1000),
            ev(EV_SYN, SYN_REPORT, 0, 1000),
        ],
    );
    assert!(out.is_empty(), "baseline must not emit");
    // Off transition.
    let out = feed_raw_events(
        &mut p,
        &[
            ev(EV_SW, SW_MICROPHONE_INSERT, 0, 1200),
            ev(EV_SYN, SYN_REPORT, 0, 1200),
        ],
    );
    let mic: Vec<_> = out
        .into_iter()
        .filter_map(|e| match e {
            capsulad::touch::device::TouchStreamEvent::Mic(m) => Some(m),
            _ => None,
        })
        .collect();
    assert_eq!(mic.len(), 1);
    assert_eq!(mic[0].state, capsulad::touch::mic::MicState::Off);
}

#[test]
fn swipe_stream_through_pipeline() {
    let cfg = Config::default();
    let mut p = TouchPipeline::new(&cfg, None);
    let mut events = Vec::new();
    // Panel coords are (raw_y, raw_x): raw_y decreasing at the center row is
    // an edge-to-edge left swipe. Tracking-id churn must not split the arc.
    for (ts, id, y) in [
        (1000, 1, 520),
        (1010, 1, 480),
        (1020, -1, 440),
        (1040, 2, 400),
        (1060, 3, 340),
        (1070, -1, 280),
        (1080, 4, 220),
        (1090, 5, 160),
        (1100, -1, 100),
        (1110, 6, 30),
    ] {
        events.extend(mt_frame(ts, id, 275, y));
    }
    assert_eq!(
        collect(&mut p, &events),
        vec![Gesture::Swipe {
            direction: Direction::Left
        }]
    );
}

#[test]
fn rotate_stream_through_pipeline() {
    let cfg = Config::default();
    let mut p = TouchPipeline::new(&cfg, None);
    let mut events = Vec::new();
    // 120-degree arc on the outer ring (r=180 > 99 px center zone).
    events.extend(mt_frame(0, 1, 275, 455));
    for i in 1..=12u64 {
        let a = (i as f64 * 10.0).to_radians();
        let raw_x = (275.0 + a.sin() * 180.0) as i32;
        let raw_y = (275.0 + a.cos() * 180.0) as i32;
        events.extend(mt_frame(
            i * 30,
            if i % 4 == 0 { -1 } else { 1 },
            raw_x,
            raw_y,
        ));
    }
    let out = collect(&mut p, &events);
    assert!(
        out.iter().any(|g| matches!(
            g,
            Gesture::Rotate {
                phase: RotatePhase::Start,
                ..
            }
        )),
        "expected rotate start, got {out:?}"
    );
    assert!(
        out.iter().any(|g| matches!(
            g,
            Gesture::Rotate {
                phase: RotatePhase::End,
                total_deg,
                ..
            } if total_deg.abs() >= 90.0
        )),
        "expected rotate end, got {out:?}"
    );
}

#[test]
fn long_press_stream_fires_after_silence_through_pipeline() {
    let cfg = Config::default();
    let mut p = TouchPipeline::new(&cfg, None);
    assert!(gestures(p.feed_batch(&mt_frame(1000, 1, 275, 275))).is_empty());
    // No coordinate frame after 700 ms: the deadline must still emit it.
    assert_eq!(gestures(p.tick_at(1700)), vec![Gesture::LongPress]);
    assert!(
        gestures(p.tick_at(2600)).is_empty(),
        "long press must emit once"
    );
    assert!(
        gestures(p.flush_final()).is_empty(),
        "held press must not close as a tap"
    );
}
