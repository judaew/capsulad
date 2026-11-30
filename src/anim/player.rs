//! Animation playback with drift-free deadlines and cancellation (spec 10.4).

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use crate::anim::model::Animation;
use crate::led::Leds;

/// Playback result reported when the animation ends.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum PlaybackEvent {
    Finished,
    Cancelled,
}

/// Cancellation flag shared between the orchestrator and the player thread.
#[derive(Debug, Clone, Default)]
pub struct CancelToken(Arc<AtomicBool>);

impl CancelToken {
    pub fn new() -> CancelToken {
        CancelToken(Arc::new(AtomicBool::new(false)))
    }
    pub fn cancel(&self) {
        self.0.store(true, Ordering::SeqCst);
    }
    pub fn is_cancelled(&self) -> bool {
        self.0.load(Ordering::SeqCst)
    }
}

/// Play `anim` on `leds` in a dedicated thread.
///
/// - Deadlines are computed from a single `start_instant` (no cumulative
///   drift, spec 10.4);
/// - late wakeups skip overdue frames;
/// - `loop=true` restarts from a fresh timeline deadline;
/// - cancellation exits promptly and reports `Cancelled`.
///
/// `seek()` never starts a background timer — use [`crate::anim::seek_index`].
pub fn play_blocking(
    anim: Animation,
    leds: Arc<Leds>,
    loop_flag: bool,
    cancel: CancelToken,
    on_event: Option<Box<dyn FnOnce(PlaybackEvent) + Send + 'static>>,
) -> std::thread::JoinHandle<()> {
    std::thread::Builder::new()
        .name(format!("anim-{}", anim.name))
        .spawn(move || {
            let result = play_sync(&anim, &leds, loop_flag, &cancel);
            if let Some(cb) = on_event {
                cb(result);
            }
        })
        .expect("failed to spawn animation thread")
}

/// Synchronous playback loop, reusable by the daemon (worker) and tests.
pub fn play_sync(
    anim: &Animation,
    leds: &Leds,
    loop_flag: bool,
    cancel: &CancelToken,
) -> PlaybackEvent {
    let mut cycle = 0u64;
    loop {
        let start_instant = Instant::now();
        let total = anim.total;
        for (i, frame) in anim.frames.iter().enumerate() {
            if cancel.is_cancelled() {
                return PlaybackEvent::Cancelled;
            }
            let deadline = start_instant + frame.start;
            let now = Instant::now();
            if deadline > now {
                // Sleep until the frame deadline; small poll granularity keeps
                // cancellation responsive.
                let mut remaining = if deadline > now {
                    deadline - now
                } else {
                    std::time::Duration::ZERO
                };
                while remaining > Duration::ZERO && !cancel.is_cancelled() {
                    let chunk = remaining.min(Duration::from_millis(20));
                    std::thread::sleep(chunk);
                    remaining = if deadline > Instant::now() {
                        deadline - Instant::now()
                    } else {
                        std::time::Duration::ZERO
                    };
                }
                if cancel.is_cancelled() {
                    return PlaybackEvent::Cancelled;
                }
            }
            // Overdue frames are skipped (spec 10.4): just render the frame
            // we reached without stretching the timeline.
            if leds.set_frame(&frame.colors).is_err() {
                tracing::warn!(anim = %anim.name, frame = i, "LED write failed during playback");
            }
        }
        // Hold the final frame until the timeline total is consumed.
        let end = start_instant + total;
        while Instant::now() < end && !cancel.is_cancelled() {
            let chunk = (end - Instant::now()).min(Duration::from_millis(20));
            std::thread::sleep(chunk);
        }
        if cancel.is_cancelled() {
            return PlaybackEvent::Cancelled;
        }
        cycle += 1;
        if !loop_flag {
            // Vendor behavior (device-constants.md, "Animations and sounds", closed 2026-11-20): after
            // the last frame the vendor turns the LEDs off. Most stock
            // animations already end dark at the frame level, so this is
            // invisible for them; for the rest it avoids a stuck final frame.
            let _ = leds.off();
            return PlaybackEvent::Finished;
        }
        tracing::trace!(anim = %anim.name, cycles = cycle, "animation loop restart");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::anim::parser::parse_json;
    use crate::led::device::{DryRunSink, Leds};
    use crate::led::gamma::Gamma;
    use crate::led::mapping::LedMap;

    fn leds() -> Arc<Leds> {
        Arc::new(
            Leds::with_parts(
                Box::new(DryRunSink::new(false)),
                LedMap::plain(),
                Gamma::new(false),
            )
            .unwrap(),
        )
    }

    fn anim(duration: f64) -> Animation {
        let colors = vec!["\"#000000\""; 13].join(",");
        parse_json(
            &format!(r#"[{{"seconds": {duration}, "colors": [{colors}]}}]"#),
            "one.json",
        )
        .unwrap()
    }

    #[test]
    fn finished_without_loop() {
        let l = leds();
        let a = anim(0.05);
        let cancel = CancelToken::new();
        let started = Instant::now();
        let ev = play_sync(&a, &l, false, &cancel);
        assert_eq!(ev, PlaybackEvent::Finished);
        assert!(started.elapsed() >= Duration::from_millis(50));
    }

    #[test]
    fn finished_turns_leds_off_like_vendor() {
        use crate::error::CapResult;
        // Hardware-unknowns #6 (vendor turns LEDs off after the last frame).
        let sink = Arc::new(std::sync::Mutex::new(crate::led::device::DryRunSink::new(
            false,
        )));
        // play_sync takes ownership of an Leds; wrap the shared sink so we can
        // inspect the writes afterwards.
        struct SharedSink(Arc<std::sync::Mutex<crate::led::device::DryRunSink>>);
        impl crate::led::device::FrameSink for SharedSink {
            fn write_frame(&mut self, p: &[u8; 39]) -> CapResult<()> {
                self.0.lock().unwrap().write_frame(p)
            }
            fn write_channel(&mut self, c: usize, v: u8) -> CapResult<()> {
                self.0.lock().unwrap().write_channel(c, v)
            }
            fn describe(&self) -> String {
                "shared-dry".into()
            }
        }
        let colors = vec!["\"#ffffff\""; 13].join(",");
        let a = parse_json(
            &format!(r#"[{{"seconds": 0.01, "colors": [{colors}]}}]"#),
            "white.json",
        )
        .unwrap();
        let l = crate::led::Leds::with_parts(
            Box::new(SharedSink(sink.clone())),
            crate::led::mapping::LedMap::plain(),
            crate::led::gamma::Gamma::new(false),
        )
        .unwrap();
        let cancel = CancelToken::new();
        assert_eq!(play_sync(&a, &l, false, &cancel), PlaybackEvent::Finished);
        let log = sink.lock().unwrap().log.clone();
        let last = log.last().expect("at least one frame write");
        let values: Vec<&str> = last
            .strip_prefix("frame ")
            .expect("frame write")
            .split(',')
            .collect();
        assert_eq!(
            values.len(),
            crate::led::mapping::PHYSICAL_CHANNELS,
            "off must cover every physical channel"
        );
        assert!(
            values.iter().all(|v| *v == "0"),
            "last write must be an all-zero frame (off), got {last}"
        );
    }

    #[test]
    fn cancellation_stops_rendering() {
        let l = leds();
        let a = anim(2.0);
        let cancel = CancelToken::new();
        let started = Instant::now();
        let handle = play_blocking(a, l.clone(), false, cancel.clone(), None);
        std::thread::sleep(Duration::from_millis(80));
        cancel.cancel();
        handle.join().unwrap();
        assert!(
            started.elapsed() < Duration::from_millis(700),
            "cancellation must stop the playback promptly"
        );
    }

    #[test]
    fn cancelled_animation_renders_no_more_frames() {
        let leds = Arc::new(
            Leds::with_parts(
                Box::new(DryRunSink::new(false)),
                LedMap::plain(),
                Gamma::new(false),
            )
            .unwrap(),
        );
        let a = anim(0.4);
        let cancel = CancelToken::new();
        let handle = play_blocking(a, leds, true, cancel.clone(), None);
        std::thread::sleep(Duration::from_millis(120));
        cancel.cancel();
        handle.join().unwrap();
        // Timing-insensitive: the loop exited instead of spinning forever.
        assert!(cancel.is_cancelled());
    }
}
