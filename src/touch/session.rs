//! Session-based gesture recognizer (2026-11-23, raw-capture driven).
//!
//! The hy46 panel drops and reissues `ABS_MT_TRACKING_ID` many times during
//! one physical gesture (device captures: 6..23 micro-contacts per swipe or
//! turn, 8..148 ms apart). Treating an id lifetime as a touch boundary is what
//! produced the old chaotic event stream. Here a *session* is a chain of
//! frames joined by time and position continuity; id down/up only hints at
//! press state and never ends a session by itself.
//!
//! One class wins per session:
//! - rotate: radius stays on the outer ring, angle is monotonic, |turn| large;
//! - swipe: edge-to-edge move across the panel (both endpoints near opposite
//!   edges); a shorter cross-panel move is ignored;
//! - long press: long duration, small net chord (jitter path is irrelevant);
//! - tap family: short duration, small chord, counted in the double window.
//!
//! Join constants come from the raw captures; recognition thresholds are in
//! `GestureConfig`.

use crate::touch::contact::{
    ABS_MT_POSITION_X, ABS_MT_POSITION_Y, ABS_MT_TRACKING_ID, ABS_X, ABS_Y, BTN_TOUCH, EV_ABS,
    EV_KEY, RawEvent,
};
use crate::touch::gestures::{Direction, Gesture, GestureConfig, RotateDir, RotatePhase};
use crate::touch::transform::Axes;

/// Panel churn: one physical gesture contains 6..23 micro-contacts with
/// 8..148 ms gaps and small positional jumps. A second deliberate tap inside
/// the same joined session has a release→press gap >=100 ms (live capture:
/// 128 ms), while churn inside one contact is 14..20 ms. Rotate/swipe/long
/// press are classified before the tap family, so their longer churn gaps
/// cannot be misread as taps.
const JOIN_MS: u64 = 160;
const JOIN_MAX_JUMP: f64 = 200.0;
/// While the finger is still down the panel may go completely quiet for a
/// while. That gap must NOT split a held press into several tap sessions
/// (which used to surface as TripleTap → pairing instead of long_press).
/// A lost release event is covered by this generous upper bound.
const PRESSED_GAP_LIMIT_MS: u64 = 4000;
const TAP_REPEAT_GAP_MS: u64 = 100;
/// Max per-frame angle step counted into rotation (larger = churn jump).
const MAX_ANGLE_STEP_DEG: f64 = 60.0;
const MONOTONIC_RATIO: f64 = 0.70;
const SMALL_CHORD_PX: f64 = 60.0;
/// A swipe is a deliberate full-panel move, not any long chord. Both ends must
/// be within 50% of the panel radius from an edge along the movement axis
/// (137 px of a 275 px half-span) and on opposite sides of the center. The
/// outer half still excludes short cross-center moves and the ~95 px tap
/// jitter seen in the captures. Real fingers do not reach the bezel, so this
/// band is deliberately generous.
const SWIPE_EDGE_BAND_RATIO: f64 = 0.50;
/// A tap can wander ~180 px on this panel (captures: chord 42 px, path 177 px)
/// because the finger jitters between micro-contacts.
const TAP_PATH_PX: f64 = 200.0;

#[derive(Debug, Clone, Copy)]
struct Point {
    ts: u64,
    px: f64,
    py: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SessionMode {
    Undecided,
    Rotate,
    LongPress,
}

#[derive(Debug)]
struct Active {
    start_ts: u64,
    points: Vec<Point>,
    last_angle: f64,
    turn: f64,
    pos_steps: u32,
    neg_steps: u32,
    /// Physical presses joined into this session. The panel reissues ids
    /// within one contact; only a release→press gap >= TAP_REPEAT_GAP_MS
    /// counts as another tap.
    presses: u32,
    last_release: Option<u64>,
    center_touched: bool,
    mode: SessionMode,
    last_emit_deg: f64,
}

impl Active {
    fn new(p: Point, cfg: &GestureConfig) -> Self {
        let (cx, cy) = cfg.center;
        Active {
            start_ts: p.ts,
            points: vec![p],
            last_angle: (p.py - cy).atan2(p.px - cx).to_degrees(),
            turn: 0.0,
            pos_steps: 0,
            neg_steps: 0,
            presses: 1,
            last_release: None,
            // A session that starts in the center zone must not be allowed to
            // become a rotation once the finger wanders onto the outer ring.
            center_touched: radius_at(cfg, p.px, p.py) < cfg.rot_min_ring_dist,
            mode: SessionMode::Undecided,
            last_emit_deg: 0.0,
        }
    }

    fn last(&self) -> Point {
        *self.points.last().expect("active session has a point")
    }
}

#[derive(Debug)]
struct PendingTaps {
    count: u32,
    decision_ts: u64,
}

/// Consumes raw SYN_REPORT frames and emits gestures. Pure: no I/O, no clock.
#[derive(Debug)]
pub struct SessionTracker {
    cfg: GestureConfig,
    axes: Option<Axes>,
    active: Option<Active>,
    last_point: Option<Point>,
    pressed: bool,
    raw_x: i32,
    raw_y: i32,
    pending: Option<PendingTaps>,
}

fn angle_at(cfg: &GestureConfig, px: f64, py: f64) -> f64 {
    let (cx, cy) = cfg.center;
    (py - cy).atan2(px - cx).to_degrees()
}

fn radius_at(cfg: &GestureConfig, px: f64, py: f64) -> f64 {
    let (cx, cy) = cfg.center;
    (px - cx).hypot(py - cy)
}

fn chord(a: &Active) -> f64 {
    let first = a.points.first().expect("active session has a point");
    let last = a.last();
    (last.px - first.px).hypot(last.py - first.py)
}

fn min_radius(cfg: &GestureConfig, a: &Active) -> f64 {
    a.points
        .iter()
        .map(|p| radius_at(cfg, p.px, p.py))
        .fold(f64::INFINITY, f64::min)
}

/// A chord alone is not a swipe: a short move through the center, or the
/// coordinate jitter after a tap series, must stay neutral. `cfg.center` is
/// also the half-span of the panel, so the edge zones are derived per axis.
fn edge_to_edge(cfg: &GestureConfig, first: &Point, last: &Point, horizontal: bool) -> bool {
    let (cx, cy) = cfg.center;
    let (half, start, end) = if horizontal {
        (cx, first.px, last.px)
    } else {
        (cy, first.py, last.py)
    };
    if half <= 0.0 {
        return false;
    }
    let band = half * SWIPE_EDGE_BAND_RATIO;
    let near_start = start <= band;
    let near_end = end >= 2.0 * half - band;
    let opposite_ends = (near_start && near_end) || (start >= 2.0 * half - band && end <= band);
    // Explicit center crossing keeps a same-side edge scramble out as well.
    opposite_ends && (start - half) * (end - half) < 0.0
}

fn unwrap(delta: f64) -> f64 {
    let mut d = delta;
    while d > 180.0 {
        d -= 360.0;
    }
    while d < -180.0 {
        d += 360.0;
    }
    d
}

fn dir(turn: f64) -> RotateDir {
    if turn >= 0.0 {
        RotateDir::Cw
    } else {
        RotateDir::Ccw
    }
}

impl SessionTracker {
    pub fn new(cfg: GestureConfig, axes: Option<Axes>) -> Self {
        SessionTracker {
            cfg,
            axes,
            active: None,
            last_point: None,
            pressed: false,
            raw_x: 0,
            raw_y: 0,
            pending: None,
        }
    }

    fn panel(&self, raw_x: i32, raw_y: i32) -> (f64, f64) {
        match self.axes {
            Some(a) => {
                let s = a.swapped();
                ((raw_y - s.x_min) as f64, (s.y_max - raw_x) as f64)
            }
            None => (raw_y as f64, raw_x as f64),
        }
    }

    /// Feed one raw batch (one SYN_REPORT frame). Returns gestures to forward.
    pub fn feed_frame(&mut self, frame: &[RawEvent]) -> Vec<Gesture> {
        let mut out = Vec::new();
        let mut ts = None;
        let mut id: Option<i32> = None;
        let mut mt = false;
        let mut btn: Option<i32> = None;
        let mut coord = false;

        for ev in frame {
            ts = Some(ev.ts_ms);
            match (ev.r#type, ev.code) {
                (EV_ABS, ABS_MT_TRACKING_ID) => {
                    mt = true;
                    id = Some(ev.value);
                }
                (EV_ABS, ABS_MT_POSITION_X) | (EV_ABS, ABS_X) => {
                    self.raw_x = ev.value;
                    coord = true;
                }
                (EV_ABS, ABS_MT_POSITION_Y) | (EV_ABS, ABS_Y) => {
                    self.raw_y = ev.value;
                    coord = true;
                }
                (EV_KEY, BTN_TOUCH) => btn = Some(ev.value),
                _ => {}
            }
        }
        let Some(ts) = ts else { return out };

        let was_pressed = self.pressed;
        // BTN_TOUCH is the physical contact state. Some panels reissue
        // ABS_MT_TRACKING_ID -1 during one held press; trusting that id here
        // used to turn a long press into a series of taps (→ pairing).
        if let Some(v) = btn {
            self.pressed = v != 0;
        } else if let Some(v) = id {
            self.pressed = v >= 0;
        }
        if !mt && btn.is_none() && !coord {
            return out;
        }

        let point = if coord || self.last_point.is_some() {
            let (px, py) = if coord {
                self.panel(self.raw_x, self.raw_y)
            } else {
                let p = self.last_point.expect("last point present");
                (p.px, p.py)
            };
            Some(Point { ts, px, py })
        } else if self.pressed {
            // BTN_TOUCH-only devices/tests have no ABS payload; use the panel
            // center so a tap still has a stationary, inner-zone trajectory.
            Some(Point {
                ts,
                px: self.cfg.center.0,
                py: self.cfg.center.1,
            })
        } else {
            None
        };

        if self.pressed {
            if let Some(p) = point {
                if let Some(active) = self.active.as_mut() {
                    let gap = ts.saturating_sub(active.last().ts);
                    let jump = (p.px - active.last().px).hypot(p.py - active.last().py);
                    // A real BTN_TOUCH 0→1 is always a new deliberate contact,
                    // even after a slow 500 ms gap between taps. With MT-only
                    // panels the id churn inside a hold is indistinguishable
                    // from a tap gap, so require the ended contact to have
                    // been short (<= tap_ms) before counting a new press.
                    let new_press = if btn.is_some_and(|v| v != 0) {
                        !was_pressed
                    } else {
                        active.last_release.is_some_and(|t| {
                            ts.saturating_sub(t) >= TAP_REPEAT_GAP_MS
                                && ts.saturating_sub(active.start_ts) <= self.cfg.tap_ms
                        })
                    };
                    let split = if self.pressed && !new_press {
                        // A time gap is harmless while the finger is still on
                        // the panel; only a real position jump starts a new
                        // session. Otherwise a quiet 200..800 ms pause during
                        // a long hold becomes 2-3 "taps".
                        gap > PRESSED_GAP_LIMIT_MS || jump > JOIN_MAX_JUMP
                    } else {
                        gap > JOIN_MS || jump > JOIN_MAX_JUMP
                    };
                    if split {
                        let mut closed = self.active.take().expect("active session");
                        self.close(&mut closed, &mut out);
                        self.active = Some(Active::new(p, &self.cfg));
                    } else {
                        // A fast deliberate second tap can land inside this
                        // joined session (live capture: 128 ms release→press).
                        // Churn inside one contact is 14..20 ms, so only a gap
                        // >= TAP_REPEAT_GAP_MS counts as another physical tap.
                        // Do this only on the joined path: a longer gap closes
                        // the session and starts a fresh one (presses = 1).
                        if !was_pressed {
                            if let Some(last_release) = active.last_release {
                                if ts.saturating_sub(last_release) >= TAP_REPEAT_GAP_MS {
                                    active.presses += 1;
                                }
                            }
                        }
                        Self::extend(&self.cfg, active, p, &mut out);
                    }
                } else {
                    self.active = Some(Active::new(p, &self.cfg));
                }
                self.last_point = Some(p);
            }
        } else if let Some(active) = self.active.as_mut() {
            if was_pressed {
                active.last_release = Some(ts);
            }
            // Release never closes immediately: the panel reissues ids within
            // ~20..150 ms during a real gesture. Silence closes in `tick`.
            if let Some(p) = point {
                self.last_point = Some(p);
                Self::extend(&self.cfg, active, p, &mut out);
            }
        }
        out
    }

    /// Long press is a deadline, not a "next frame" event. Called from both
    /// `extend()` (a frame arrived past the threshold) and `tick()` (silence
    /// after the threshold), so a held finger emits exactly once either way.
    fn maybe_long_press(
        cfg: &GestureConfig,
        active: &mut Active,
        now: u64,
        out: &mut Vec<Gesture>,
    ) {
        if active.mode == SessionMode::Undecided
            && now.saturating_sub(active.start_ts) >= cfg.long_ms
            && chord(active) <= SMALL_CHORD_PX
        {
            active.mode = SessionMode::LongPress;
            out.push(Gesture::LongPress);
        }
    }

    fn extend(cfg: &GestureConfig, active: &mut Active, p: Point, out: &mut Vec<Gesture>) {
        active.points.push(p);
        if radius_at(cfg, p.px, p.py) < cfg.rot_min_ring_dist {
            active.center_touched = true;
        }
        let angle = angle_at(cfg, p.px, p.py);
        let step = unwrap(angle - active.last_angle);
        active.last_angle = angle;
        if !active.center_touched && step.abs() <= MAX_ANGLE_STEP_DEG {
            active.turn += step;
            if step > 0.5 {
                active.pos_steps += 1;
            } else if step < -0.5 {
                active.neg_steps += 1;
            }
        }

        let steps = active.pos_steps + active.neg_steps;
        let dominant = active.pos_steps.max(active.neg_steps);
        let monotonic = steps > 0 && dominant as f64 / steps as f64 >= MONOTONIC_RATIO;
        if active.mode == SessionMode::Undecided
            && !active.center_touched
            && active.points.len() >= 3
            && active.turn.abs() >= cfg.rot_min_deg
            && monotonic
        {
            active.mode = SessionMode::Rotate;
            out.push(Gesture::Rotate {
                phase: RotatePhase::Start,
                dir: dir(active.turn),
                delta_deg: 0.0,
                total_deg: active.turn,
            });
            active.last_emit_deg = active.turn;
        }
        if active.mode == SessionMode::Rotate
            && (active.turn - active.last_emit_deg).abs() >= cfg.rot_step_deg
        {
            let delta = active.turn - active.last_emit_deg;
            active.last_emit_deg = active.turn;
            out.push(Gesture::Rotate {
                phase: RotatePhase::Move,
                // Report the dominant sweep direction: single-frame sensor
                // jitter can briefly invert `delta` (seen in CCW captures)
                // even though the physical turn never reverses.
                dir: dir(active.turn),
                delta_deg: delta,
                total_deg: active.turn,
            });
        }
        Self::maybe_long_press(cfg, active, p.ts, out);
    }

    fn close(&mut self, a: &mut Active, out: &mut Vec<Gesture>) {
        if a.mode == SessionMode::Rotate {
            out.push(Gesture::Rotate {
                phase: RotatePhase::End,
                dir: dir(a.turn),
                delta_deg: 0.0,
                total_deg: a.turn,
            });
            return;
        }
        if a.mode == SessionMode::LongPress {
            return;
        }
        let duration = a.last().ts.saturating_sub(a.start_ts);
        // Captures contain real 8..9 ms taps; the old 15 ms gate (tuned for
        // one-id contacts) dropped them. Zero disables the filter.
        if self.cfg.tap_noise_ms > 0 && duration < self.cfg.tap_noise_ms {
            return;
        }
        let net = chord(a);
        if net >= self.cfg.swipe_threshold {
            let first = a.points.first().expect("active session has a point");
            let last = a.last();
            let dx = last.px - first.px;
            let dy = last.py - first.py;
            let horizontal = dx.abs() >= dy.abs();
            if edge_to_edge(&self.cfg, first, &last, horizontal) {
                let direction = if horizontal {
                    if dx > 0.0 {
                        Direction::Right
                    } else {
                        Direction::Left
                    }
                } else if dy > 0.0 {
                    Direction::Down
                } else {
                    Direction::Up
                };
                out.push(Gesture::Swipe { direction });
                return;
            }
        }
        let path: f64 = a
            .points
            .windows(2)
            .map(|w| (w[1].px - w[0].px).hypot(w[1].py - w[0].py))
            .sum();
        let tap = duration <= self.cfg.tap_ms
            && net <= SMALL_CHORD_PX
            && path <= TAP_PATH_PX
            // 8..10 ms ring-only contacts are panel churn after a swipe, not
            // user taps (captures: r=182..239 px vs real taps r<=64 px).
            && min_radius(&self.cfg, a) < self.cfg.rot_min_ring_dist;
        if tap {
            // One gesture class per session: two fast presses joined into this
            // session count as two taps, not one. Longer waits are separate
            // sessions accumulated by `pending` as before.
            let count = self.pending.as_ref().map_or(0, |p| p.count) + a.presses;
            self.pending = Some(PendingTaps {
                count,
                decision_ts: a.last().ts + self.cfg.double_ms,
            });
        }
    }

    /// Advance timers (quiet-period session close + tap window flush).
    pub fn tick(&mut self, now: u64) -> Vec<Gesture> {
        let mut out = Vec::new();
        if let Some(active) = self.active.as_mut() {
            Self::maybe_long_press(&self.cfg, active, now, &mut out);
            let quiet = now.saturating_sub(active.last().ts);
            // A held finger with no churn frames is still one contact. Splitting
            // it here used to emit a tap series (TripleTap → pairing) instead
            // of letting the session reach the long_press threshold.
            let limit = if self.pressed {
                PRESSED_GAP_LIMIT_MS
            } else {
                JOIN_MS
            };
            if quiet > limit {
                let mut a = self.active.take().expect("active session");
                self.close(&mut a, &mut out);
                self.last_point = None;
            }
        }
        if let Some(p) = self.pending.as_ref() {
            // A follow-up tap may already be down when the window expires
            // (captures: tap starts 16 ms before the previous one's deadline).
            // Hold the decision until that session closes, otherwise a 3-tap
            // series is split into Tap + DoubleTap.
            let next_tap_pending = self
                .active
                .as_ref()
                .is_some_and(|a| a.start_ts < p.decision_ts);
            if now >= p.decision_ts && !next_tap_pending {
                let count = p.count;
                self.pending = None;
                out.push(match count {
                    1 => Gesture::Tap,
                    2 => Gesture::DoubleTap,
                    3 => Gesture::TripleTap,
                    n => Gesture::MultiTap { count: n },
                });
            }
        }
        out
    }

    /// Final flush for file playback / shutdown. Closing the trailing session
    /// can create a pending tap, so advance both deadlines in order.
    pub fn flush_final(&mut self) -> Vec<Gesture> {
        let mut out = Vec::new();
        // This is the end of the capture, not a quiet moment inside a held
        // contact, so ignore PRESSED_GAP_LIMIT_MS and close unconditionally.
        if let Some(mut a) = self.active.take() {
            self.close(&mut a, &mut out);
            self.last_point = None;
        }
        if let Some(p) = self.pending.as_ref() {
            out.extend(self.tick(p.decision_ts));
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::touch::contact::{EV_SYN, SYN_REPORT};

    fn cfg() -> GestureConfig {
        GestureConfig {
            tap_ms: 350,
            long_ms: 700,
            double_ms: 350,
            tap_noise_ms: 5,
            swipe_threshold: 80.0,
            center: (137.5, 137.5),
            rot_min_ring_dist: 49.5, // 0.36 * 137.5
            rot_min_deg: 90.0,
            rot_step_deg: 15.0,
        }
    }

    /// Real 550x550 panel geometry for swipe tests: `center` doubles as the
    /// half-span, so edge zones are x/y <= 110 and >= 440.
    fn panel_cfg() -> GestureConfig {
        GestureConfig {
            tap_ms: 350,
            long_ms: 700,
            double_ms: 350,
            tap_noise_ms: 5,
            swipe_threshold: 82.5,
            center: (275.0, 275.0),
            rot_min_ring_dist: 99.0,
            rot_min_deg: 90.0,
            rot_step_deg: 15.0,
        }
    }

    fn frame(ts: u64, events: &[(u16, u16, i32)]) -> Vec<RawEvent> {
        let mut v: Vec<RawEvent> = events
            .iter()
            .map(|&(ty, code, value)| RawEvent {
                r#type: ty,
                code,
                value,
                ts_ms: ts,
            })
            .collect();
        v.push(RawEvent {
            r#type: EV_SYN,
            code: SYN_REPORT,
            value: 0,
            ts_ms: ts,
        });
        v
    }

    fn feed(t: &mut SessionTracker, frames: Vec<Vec<RawEvent>>) -> Vec<Gesture> {
        let mut out = Vec::new();
        for f in frames {
            out.extend(t.feed_frame(&f));
            let ts = f.last().expect("frame has SYN").ts_ms;
            out.extend(t.tick(ts));
        }
        out
    }

    fn mf(ts: u64, id: i32, x: i32, y: i32) -> Vec<RawEvent> {
        frame(
            ts,
            &[
                (EV_ABS, ABS_MT_TRACKING_ID, id),
                (EV_ABS, ABS_MT_POSITION_X, x),
                (EV_ABS, ABS_MT_POSITION_Y, y),
            ],
        )
    }

    #[test]
    fn tracking_id_churn_does_not_split_a_swipe() {
        // Panel coords are (raw_y, 550 - raw_x): raw_y decreasing is a left
        // swipe, raw_x stays near the center row. Endpoints 520 -> 30 px are
        // both in the outer 50% band, so this is a true edge-to-edge move.
        let axes = Axes {
            x_min: 0,
            x_max: 550,
            y_min: 0,
            y_max: 550,
        };
        let mut t = SessionTracker::new(panel_cfg(), Some(axes));
        let frames = vec![
            mf(1000, 1, 275, 520),
            mf(1010, 1, 275, 480),
            mf(1020, -1, 275, 440),
            mf(1040, 2, 275, 400),
            mf(1060, 3, 275, 340),
            mf(1070, -1, 275, 280),
            mf(1080, 4, 275, 220),
            mf(1090, 5, 275, 160),
            mf(1100, -1, 275, 100),
            mf(1110, 6, 275, 30),
        ];
        let mut out = feed(&mut t, frames);
        out.extend(t.flush_final());
        assert_eq!(
            out,
            vec![Gesture::Swipe {
                direction: Direction::Left
            }]
        );
    }

    #[test]
    fn rotate_needs_outer_ring_and_monotonic_arc() {
        let mut t = SessionTracker::new(cfg(), None);
        let mut frames = vec![mf(0, 1, 237, 0)];
        for i in 1..=12 {
            let a = (i as f64 * 10.0).to_radians();
            frames.push(mf(
                i * 30,
                if i % 4 == 0 { -1 } else { 1 },
                (137.5 + a.cos() * 100.0) as i32,
                (137.5 + a.sin() * 100.0) as i32,
            ));
        }
        let mut out = feed(&mut t, frames);
        out.extend(t.flush_final());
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
            out.iter().any(|g| matches!(g, Gesture::Rotate { phase: RotatePhase::End, total_deg, .. } if total_deg.abs() >= 90.0)),
            "expected rotate end, got {out:?}"
        );
    }

    #[test]
    fn circle_inside_old_ring_still_rotates() {
        // cfg center (137.5, 137.5): old inner radius 82.5 px killed any
        // gesture dipping inside it. The 2 cm center zone is 49.5 px here, so
        // a 70 px circle must now be a clean rotation.
        let mut t = SessionTracker::new(cfg(), None);
        let mut frames = Vec::new();
        for i in 0..=14u64 {
            let a = (i as f64 * 12.0).to_radians();
            frames.push(mf(
                i * 30,
                if i % 4 == 0 { -1 } else { 1 },
                (137.5 + a.cos() * 70.0) as i32,
                (137.5 + a.sin() * 70.0) as i32,
            ));
        }
        let mut out = feed(&mut t, frames);
        out.extend(t.flush_final());
        assert!(
            out.iter().any(|g| matches!(
                g,
                Gesture::Rotate {
                    phase: RotatePhase::Start,
                    ..
                }
            )),
            "expected rotate start for a 70 px circle, got {out:?}"
        );
    }

    #[test]
    fn center_start_arc_is_not_rotate() {
        let mut t = SessionTracker::new(cfg(), None);
        // First point is dead center; the rest walks the rotation ring. The
        // center zone is sticky for the whole session, so this is not a turn.
        let mut frames = vec![mf(0, 1, 137, 137)];
        for i in 1..=12u64 {
            let a = (i as f64 * 10.0).to_radians();
            frames.push(mf(
                i * 30,
                if i % 4 == 0 { -1 } else { 1 },
                (137.5 + a.cos() * 100.0) as i32,
                (137.5 + a.sin() * 100.0) as i32,
            ));
        }
        let mut out = feed(&mut t, frames);
        out.extend(t.flush_final());
        assert!(
            !out.iter().any(|g| matches!(g, Gesture::Rotate { .. })),
            "center-start arc produced {out:?}"
        );
    }

    #[test]
    fn edge_to_edge_through_center_is_swipe_not_rotate() {
        let mut t = SessionTracker::new(panel_cfg(), None);
        let frames = vec![
            mf(0, 1, 520, 275),
            mf(30, 1, 400, 275),
            mf(60, -1, 150, 275),
            mf(80, 2, 30, 275),
        ];
        let mut out = feed(&mut t, frames);
        out.extend(t.flush_final());
        assert!(out.iter().any(|g| matches!(g, Gesture::Swipe { .. })));
        assert!(!out.iter().any(|g| matches!(g, Gesture::Rotate { .. })));
    }

    #[test]
    fn short_cross_panel_move_is_not_swipe() {
        let mut t = SessionTracker::new(panel_cfg(), None);
        // Chord 190 px > swipe_threshold and crosses the center, but both ends
        // are far from the panel edges: a short move must stay neutral.
        let frames = vec![
            mf(0, 1, 180, 275),
            mf(40, 1, 250, 275),
            mf(80, -1, 320, 275),
            mf(120, 2, 370, 275),
        ];
        let mut out = feed(&mut t, frames);
        out.extend(t.flush_final());
        assert!(
            !out.iter().any(|g| matches!(g, Gesture::Swipe { .. })),
            "short cross-panel move produced {out:?}"
        );
    }

    #[test]
    fn edge_to_edge_shorter_than_two_cm_is_not_swipe() {
        // Discovered axes: post-transform x span 300, y span 550 (R = 275 px,
        // 100 px/cm). The horizontal edge band allows a 180 px (1.8 cm) chord,
        // but the physical 2 cm floor must still reject it.
        // raw X span 550 (→ panel y), raw Y span 300 (→ panel x).
        let axes = Axes {
            x_min: 0,
            x_max: 550,
            y_min: 0,
            y_max: 300,
        };
        let cfg = GestureConfig::from_axes(&crate::config::Config::default(), Some(&axes));
        assert_eq!(cfg.swipe_threshold, 200.0);

        let mut t = SessionTracker::new(cfg.clone(), Some(axes));
        let short = vec![mf(0, 1, 275, 60), mf(40, 1, 275, 150), mf(80, -1, 275, 240)];
        let mut out = feed(&mut t, short);
        out.extend(t.flush_final());
        assert!(
            !out.iter().any(|g| matches!(g, Gesture::Swipe { .. })),
            "1.8 cm edge-to-edge move produced {out:?}"
        );

        // The same edge-to-edge move at 220 px (2.2 cm) is a swipe.
        let mut t = SessionTracker::new(cfg, Some(axes));
        let long = vec![mf(0, 1, 275, 60), mf(40, 1, 275, 170), mf(80, -1, 275, 280)];
        let mut out = feed(&mut t, long);
        out.extend(t.flush_final());
        assert_eq!(
            out,
            vec![Gesture::Swipe {
                direction: Direction::Right
            }]
        );
    }

    #[test]
    fn vertical_edge_to_edge_is_swipe() {
        let mut t = SessionTracker::new(panel_cfg(), None);
        // Without axes the panel coords are (raw_y, raw_x): varying raw_x is
        // a vertical move in post-transform space.
        let frames = vec![
            mf(0, 1, 520, 275),
            mf(30, 1, 400, 275),
            mf(60, -1, 150, 275),
            mf(80, 2, 30, 275),
        ];
        let mut out = feed(&mut t, frames);
        out.extend(t.flush_final());
        assert_eq!(
            out,
            vec![Gesture::Swipe {
                direction: Direction::Up
            }]
        );
    }

    #[test]
    fn swipe_tolerates_finger_stopping_short_of_the_bezel() {
        let mut t = SessionTracker::new(panel_cfg(), None);
        // Without axes the panel coords are (raw_y, raw_x), so the last
        // argument moves horizontally. 100/450 px are 110/95 px from the
        // edges of a 550 px panel — a real finger rarely reaches the bezel.
        let frames = vec![
            mf(0, 1, 275, 100),
            mf(60, 1, 275, 275),
            mf(120, -1, 275, 450),
        ];
        let mut out = feed(&mut t, frames);
        out.extend(t.flush_final());
        assert_eq!(
            out,
            vec![Gesture::Swipe {
                direction: Direction::Right
            }]
        );
    }

    #[test]
    fn tap_series_is_flushed_as_one_gesture() {
        let mut t = SessionTracker::new(cfg(), None);
        let mut frames = Vec::new();
        for i in 0..3u64 {
            frames.push(mf(i * 300, 1, 130, 130));
            frames.push(mf(i * 300 + 80, -1, 130, 130));
        }
        let mut out = feed(&mut t, frames);
        out.extend(t.flush_final());
        assert_eq!(out, vec![Gesture::TripleTap]);
    }

    #[test]
    fn short_ring_contact_is_churn_not_tap() {
        // Captures after a swipe contain 8..10 ms two-frame contacts at
        // r=182..239 px. They are panel residue, not user taps.
        let axes = Axes {
            x_min: 0,
            x_max: 550,
            y_min: 0,
            y_max: 550,
        };
        let mut t = SessionTracker::new(cfg(), Some(axes));
        let frames = vec![mf(1000, 7, 275, 75), mf(1009, -1, 275, 75)];
        assert!(feed(&mut t, frames).is_empty());
    }

    #[test]
    fn eight_millisecond_center_tap_is_kept() {
        // One-id legacy recognizer dropped these (noise gate 15 ms); the raw
        // captures show real taps as short as 8 ms.
        let axes = Axes {
            x_min: 0,
            x_max: 550,
            y_min: 0,
            y_max: 550,
        };
        let mut t = SessionTracker::new(cfg(), Some(axes));
        // Test cfg center is (137.5, 137.5); with axes 0..550 that maps to
        // raw (x=412, y=138) after swap+invert.
        let mut out = feed(&mut t, vec![mf(1000, 7, 412, 138), mf(1008, -1, 412, 138)]);
        out.extend(t.flush_final());
        assert_eq!(out, vec![Gesture::Tap]);
    }

    #[test]
    fn long_press_fires_once_despite_jitter() {
        let mut t = SessionTracker::new(cfg(), None);
        let mut frames = vec![mf(0, 1, 130, 130)];
        for i in 1..=9u64 {
            let x = 130 + if i % 2 == 0 { 6 } else { -6 };
            frames.push(mf(i * 100, if i % 3 == 0 { -1 } else { 1 }, x, 130));
        }
        let mut out = feed(&mut t, frames);
        out.extend(t.flush_final());
        assert_eq!(
            out.iter()
                .filter(|g| matches!(g, Gesture::LongPress))
                .count(),
            1
        );
    }

    #[test]
    fn long_press_survives_a_quiet_gap_while_finger_is_down() {
        let mut t = SessionTracker::new(cfg(), None);
        // 800 ms with no panel frames during a held contact: before the fix
        // this split into three tap sessions and opened the pairing window.
        let frames = vec![
            mf(0, 1, 137, 137),
            mf(100, 1, 137, 137),
            mf(900, 1, 137, 137),
            mf(1000, -1, 137, 137),
        ];
        let mut out = feed(&mut t, frames);
        out.extend(t.tick(1500));
        assert_eq!(
            out.iter()
                .filter(|g| matches!(g, Gesture::LongPress))
                .count(),
            1
        );
        assert!(!out.iter().any(|g| matches!(
            g,
            Gesture::Tap | Gesture::DoubleTap | Gesture::TripleTap | Gesture::MultiTap { .. }
        )));
    }

    #[test]
    fn long_press_fires_at_deadline_without_another_frame() {
        let mut t = SessionTracker::new(cfg(), None);
        let mut out = t.feed_frame(&mf(0, 1, 137, 137));
        assert!(out.is_empty());
        // No second frame after the 700 ms threshold: the deadline itself must
        // emit the gesture, not a later (possibly missing) coordinate frame.
        out.extend(t.tick(700));
        assert_eq!(out, vec![Gesture::LongPress]);
        out.extend(t.tick(1700));
        assert_eq!(out, vec![Gesture::LongPress], "long press must emit once");
        out.extend(t.flush_final());
        assert_eq!(
            out,
            vec![Gesture::LongPress],
            "held press must not close as a tap"
        );
    }

    #[test]
    fn quiet_gap_after_release_still_closes_a_tap() {
        let mut t = SessionTracker::new(cfg(), None);
        let mut out = feed(&mut t, vec![mf(0, 1, 137, 137), mf(60, -1, 137, 137)]);
        out.extend(t.tick(420));
        assert_eq!(out, vec![Gesture::Tap]);
    }

    #[test]
    fn btn_touch_wins_over_mt_id_churn_during_long_press() {
        let mut t = SessionTracker::new(cfg(), None);
        let mixed = |ts: u64, id: i32, btn: i32| {
            frame(
                ts,
                &[
                    (EV_ABS, ABS_MT_TRACKING_ID, id),
                    (EV_ABS, ABS_MT_POSITION_X, 137),
                    (EV_ABS, ABS_MT_POSITION_Y, 137),
                    (EV_KEY, BTN_TOUCH, btn),
                ],
            )
        };
        // BTN_TOUCH stays 1 while the panel churns id -1/+1. That churn must
        // not be read as releases; only the final btn=0 ends the contact.
        let frames = vec![
            mixed(0, 1, 1),
            mixed(750, 1, 1),
            mixed(800, -1, 1),
            mixed(1000, 2, 1),
            mixed(1100, -1, 1),
            mixed(1200, -1, 0),
        ];
        let mut out = feed(&mut t, frames);
        out.extend(t.tick(1500));
        assert_eq!(
            out.iter()
                .filter(|g| matches!(g, Gesture::LongPress))
                .count(),
            1
        );
        assert!(!out.iter().any(|g| matches!(
            g,
            Gesture::Tap | Gesture::DoubleTap | Gesture::TripleTap | Gesture::MultiTap { .. }
        )));
    }

    #[test]
    fn long_press_ignores_late_churn_that_looks_like_a_tap_gap() {
        let mut t = SessionTracker::new(cfg(), None);
        // After the hold already fired, the panel reissues id -1 and +1 with
        // a 200 ms release→press gap — the same shape as a deliberate second
        // tap. It must not split the held contact or open pairing.
        let frames = vec![
            mf(0, 1, 137, 137),
            mf(750, 1, 137, 137),
            mf(800, -1, 137, 137),
            mf(1000, 2, 137, 137),
            mf(1100, -1, 137, 137),
        ];
        let mut out = feed(&mut t, frames);
        out.extend(t.tick(1500));
        assert_eq!(
            out.iter()
                .filter(|g| matches!(g, Gesture::LongPress))
                .count(),
            1
        );
        assert!(!out.iter().any(|g| matches!(
            g,
            Gesture::Tap | Gesture::DoubleTap | Gesture::TripleTap | Gesture::MultiTap { .. }
        )));
    }
}
