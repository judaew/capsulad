//! LED ownership arbitration (spec 10.5/16.4): one manager decides which
//! animation owns the LEDs; higher priority preempts lower; same-class
//! replaces; `off_after` timers are generation-bound so an old timer can
//! never turn off LEDs of a newer animation.

use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use crate::anim::model::Animation;
use crate::anim::player::{CancelToken, PlaybackEvent, play_sync};
use crate::led::FrameColors;
use crate::led::Leds;

/// Stable owner id used by LED arbitration. Built-in ids are convenience
/// labels; extensions can use any `'static` id without adding a variant.
pub type OwnerId = &'static str;

/// Lower number wins. Built-ins use 1..4; extensions may choose any priority.
pub type LedPriority = u8;

/// LED owner. This is intentionally not a closed enum: new functions own
/// named owner ids with an explicit priority instead of editing `led`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct LedOwner {
    pub id: OwnerId,
    pub priority: LedPriority,
}

#[allow(non_upper_case_globals)]
impl LedOwner {
    pub const BtEvent: LedOwner = LedOwner::new("bt_event", 1);
    pub const PairingIntro: LedOwner = LedOwner::new("pairing_intro", 1);
    /// Assistant (listening / thinking / answer). Sits above Volume and
    /// Gesture, below BT events and the pairing intro.
    pub const Assistant: LedOwner = LedOwner::new("assistant", 2);
    pub const PairingWaiting: LedOwner = LedOwner::new("pairing_waiting", 2);
    pub const Volume: LedOwner = LedOwner::new("volume", 3);
    pub const Gesture: LedOwner = LedOwner::new("gesture", 4);

    pub const fn new(id: OwnerId, priority: LedPriority) -> LedOwner {
        LedOwner { id, priority }
    }

    pub const fn custom(id: OwnerId, priority: LedPriority) -> LedOwner {
        LedOwner::new(id, priority)
    }

    pub const fn named(id: OwnerId, priority: LedPriority) -> LedOwner {
        LedOwner::new(id, priority)
    }

    pub const fn with_priority(mut self, priority: LedPriority) -> LedOwner {
        self.priority = priority;
        self
    }

    pub const fn priority(self) -> LedPriority {
        self.priority
    }

    pub const fn id(self) -> OwnerId {
        self.id
    }
}

impl PartialOrd for LedOwner {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for LedOwner {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        (self.priority, self.id).cmp(&(other.priority, other.id))
    }
}

/// Notifications from the manager to the daemon (via a std mpsc bridged into
/// the tokio event loop).
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub enum LedNotify {
    /// A timed animation finished naturally.
    Finished { owner: LedOwner, generation: u64 },
    /// A run was cancelled by a higher-priority request.
    Cancelled { owner: LedOwner, generation: u64 },
    /// A deferred volume request got applied after the higher run ended.
    DeferredApplied,
    /// A generation-bound off_after timer turned the LEDs off.
    OffAfterFired { generation: u64 },
}

struct ActiveRun {
    owner: LedOwner,
    generation: u64,
    cancel: CancelToken,
}

/// One reusable `led-off-timer` thread instead of a thread per scheduled turn-off.
struct OffScheduler {
    state: Mutex<OffState>,
    condvar: Condvar,
}

struct OffState {
    job: Option<OffJob>,
}

struct OffJob {
    due: Instant,
    /// Generation bound at scheduling time; `None` means no active run then.
    bound: Option<(u64, CancelToken)>,
}

impl OffScheduler {
    fn new(
        leds: Arc<Leds>,
        notify_tx: std::sync::mpsc::Sender<LedNotify>,
        run: Arc<Mutex<Option<ActiveRun>>>,
    ) -> Arc<OffScheduler> {
        let scheduler = Arc::new(OffScheduler {
            state: Mutex::new(OffState { job: None }),
            condvar: Condvar::new(),
        });
        let worker = scheduler.clone();
        std::thread::Builder::new()
            .name("led-off-timer".into())
            .spawn(move || worker.run(leds, notify_tx, run))
            .expect("spawn led off timer");
        scheduler
    }

    fn schedule(&self, ms: u64, bound: Option<(u64, CancelToken)>) {
        let mut state = self.state.lock().expect("off timer lock");
        state.job = Some(OffJob {
            due: Instant::now() + Duration::from_millis(ms),
            bound,
        });
        self.condvar.notify_one();
    }

    fn run(
        self: Arc<Self>,
        leds: Arc<Leds>,
        notify_tx: std::sync::mpsc::Sender<LedNotify>,
        run: Arc<Mutex<Option<ActiveRun>>>,
    ) {
        let mut state = self.state.lock().expect("off timer lock");
        loop {
            let wait = match state.job.as_ref() {
                None => {
                    state = self.condvar.wait(state).expect("off timer condvar");
                    continue;
                }
                Some(job) => job.due.saturating_duration_since(Instant::now()),
            };
            if !wait.is_zero() {
                let (guard, timeout) = self
                    .condvar
                    .wait_timeout(state, wait)
                    .expect("off timer condvar");
                state = guard;
                if !timeout.timed_out() {
                    continue;
                }
            }
            let job = state.job.take().expect("off job present");
            drop(state);

            if off_should_fire(&job, &run) {
                if let Some((_, cancel)) = &job.bound {
                    cancel.cancel();
                }
                let generation = job.bound.as_ref().map(|(g, _)| *g).unwrap_or(0);
                let mut guard = run.lock().expect("led run lock");
                if guard.as_ref().is_some_and(|r| r.generation == generation) {
                    *guard = None;
                }
                drop(guard);
                let _ = leds.off();
                let _ = notify_tx.send(LedNotify::OffAfterFired { generation });
            }

            state = self.state.lock().expect("off timer lock");
        }
    }
}

fn off_should_fire(job: &OffJob, run: &Arc<Mutex<Option<ActiveRun>>>) -> bool {
    let now_active = run
        .lock()
        .expect("led run lock")
        .as_ref()
        .map(|r| r.generation);
    match (&job.bound, now_active) {
        (Some((bound_gen, _)), Some(active_gen)) if *bound_gen == active_gen => true,
        (None, None) => true,
        _ => false,
    }
}

pub struct LedManager {
    leds: Arc<Leds>,
    run: Arc<Mutex<Option<ActiveRun>>>,
    /// Latest volume frame deferred while a higher-priority run is active
    /// (spec 10.5: volume must not endlessly interrupt BT effects).
    pending_volume: Arc<Mutex<Option<FrameColors>>>,
    notify_tx: std::sync::mpsc::Sender<LedNotify>,
    generation: AtomicU64,
    off_timer: Arc<OffScheduler>,
}

impl LedManager {
    /// Create the manager; notifications are forwarded into `notify_tx`.
    pub fn new(leds: Arc<Leds>, notify_tx: std::sync::mpsc::Sender<LedNotify>) -> Arc<LedManager> {
        let run = Arc::new(Mutex::new(None));
        let off_timer = OffScheduler::new(leds.clone(), notify_tx.clone(), run.clone());
        Arc::new(LedManager {
            leds,
            run,
            pending_volume: Arc::new(Mutex::new(None)),
            notify_tx,
            generation: AtomicU64::new(1),
            off_timer,
        })
    }

    fn next_generation(&self) -> u64 {
        self.generation.fetch_add(1, Ordering::SeqCst)
    }

    /// Run an animation with ownership arbitration. Non-blocking.
    pub fn run_animation(
        &self,
        owner: LedOwner,
        anim: Arc<Animation>,
        loop_flag: bool,
        off_after_ms: Option<u64>,
    ) {
        self.arbitrate(
            owner,
            |leds, cancel, on_end| {
                // Dedicated thread per run (spec 10.4: cancellation token based).
                let leds2 = leds.clone();
                let cancel2 = cancel.clone();
                let on_end = std::sync::Arc::new(Mutex::new(Some(on_end)));
                std::thread::Builder::new()
                    .name(format!("led-{:?}", owner).to_lowercase())
                    .spawn(move || {
                        let ev = play_sync(&anim, &leds2, loop_flag, &cancel2);
                        if let Ok(mut guard) = on_end.lock()
                            && let Some(cb) = guard.take()
                        {
                            cb(ev);
                        }
                    })
                    .expect("spawn led run");
            },
            off_after_ms,
        );
    }

    /// Drive `listening.json` from a live RMS level (0..1000) during mic
    /// capture and TTS playback. Frame index is the level scaled over the
    /// animation's frames; the animation itself is never modified on disk.
    pub fn run_dynamic(&self, owner: LedOwner, anim: Arc<Animation>, level: Arc<AtomicU32>) {
        if anim.frames.is_empty() {
            return;
        }
        self.arbitrate(
            owner,
            |leds, cancel, on_end| {
                let leds = leds.clone();
                let anim = anim.clone();
                let cancel = cancel.clone();
                let on_end = Arc::new(Mutex::new(Some(on_end)));
                std::thread::Builder::new()
                    .name(format!("led-dynamic-{owner:?}").to_lowercase())
                    .spawn(move || {
                        let last = anim.frames.len() - 1;
                        while !cancel.is_cancelled() {
                            let value = level.load(Ordering::Relaxed).min(1000) as usize;
                            let idx = (value * last / 1000).min(last);
                            let _ = leds.set_frame(&anim.frames[idx].colors);
                            std::thread::sleep(Duration::from_millis(20));
                        }
                        let _ = leds.off();
                        if let Ok(mut guard) = on_end.lock()
                            && let Some(cb) = guard.take()
                        {
                            cb(PlaybackEvent::Cancelled);
                        }
                    })
                    .expect("spawn dynamic led run");
            },
            None,
        );
    }

    /// Stop and clear an owner's run (used when the assistant finishes).
    /// LEDs are only turned off when this manager actually owned them.
    pub fn clear_owner(&self, owner: LedOwner) {
        let cleared = {
            let mut cur = self.run.lock().expect("led run lock");
            if cur.as_ref().is_some_and(|r| r.owner == owner) {
                if let Some(run) = cur.take() {
                    run.cancel.cancel();
                    let _ = self.notify_tx.send(LedNotify::Cancelled {
                        owner: run.owner,
                        generation: run.generation,
                    });
                    true
                } else {
                    false
                }
            } else {
                false
            }
        };
        if cleared {
            let _ = self.leds.off();
        }
    }

    /// Show a static frame (volume indicator / instant effects).
    /// Ownership is released by `off_after` / `clear_owner`, not a helper thread.
    pub fn show_frame(&self, owner: LedOwner, frame: FrameColors) {
        self.arbitrate(
            owner,
            |leds, _cancel, _on_end| {
                let _ = leds.set_frame(&frame);
            },
            None,
        );
    }

    /// Volume indicator frame: preempts gesture feedback, defers behind
    /// BT/pairing runs (spec 10.5 rule 3).
    pub fn volume_frame(&self, frame: FrameColors) {
        let current = self
            .run
            .lock()
            .expect("led run lock")
            .as_ref()
            .map(|r| r.owner);
        if let Some(cur) = current
            && cur.priority() < LedOwner::Volume.priority()
        {
            // Higher-priority run active: remember only the latest.
            *self.pending_volume.lock().expect("pending lock") = Some(frame);
            return;
        }
        // Volume frames show until the rotate-end off timer replaces them.
        self.show_frame(LedOwner::Volume, frame);
    }

    /// Generation-bound LED off timer (spec 16.4): turn the LEDs off after
    /// `ms` **only if the run that was active at scheduling time still owns
    /// them** (no newer run started meanwhile). The timer binds to the
    /// CURRENT run's generation, not to a freshly allocated one — the previous
    /// implementation always compared against a new generation, so
    /// `fresh != gen` held forever and the volume indicator frame never
    /// turned off, which also blocked every lower-priority gesture (device
    /// report 2026-11-21).
    pub fn off_after(&self, owner: LedOwner, ms: u64) {
        // Snapshot the run active right now, but only when it belongs to the
        // requester: a rotate must not arm a timer that later cancels a BT or
        // pairing animation which took over in the meantime.
        let bound: Option<(u64, CancelToken)> = {
            let cur = self.run.lock().expect("led run lock");
            cur.as_ref()
                .filter(|r| r.owner == owner)
                .map(|r| (r.generation, r.cancel.clone()))
        };
        self.off_timer.schedule(ms, bound);
    }

    /// Immediate off (explicit requests only).
    pub fn off_now(&self) {
        let _ = self.leds.off();
    }

    fn arbitrate(
        &self,
        owner: LedOwner,
        start: impl FnOnce(&Arc<Leds>, CancelToken, Box<dyn FnOnce(PlaybackEvent) + Send + 'static>),
        off_after_ms: Option<u64>,
    ) {
        let generation = self.next_generation();
        let cancel = CancelToken::new();
        let notify_tx = self.notify_tx.clone();
        let leds = self.leds.clone();

        // Preemption / replacement (spec 10.5 rules). Priority 1 is the
        // highest; a lower-priority request (bigger number) is deferred or
        // dropped, equal/higher replaces (same class replaces, spec 10.5).
        let mut cur = self.run.lock().expect("led run lock");
        if let Some(active) = cur.take() {
            if owner.priority() > active.owner.priority() {
                // New request is LOWER priority: keep the active run.
                *cur = Some(active); // restore
                return;
            }
            // Preempt: cancel the run; its off_after timer self-guards by
            // generation (spec 16.4).
            active.cancel.cancel();
            let _ = notify_tx.send(LedNotify::Cancelled {
                owner: active.owner,
                generation: active.generation,
            });
        }

        // Start the run.
        let tx2 = notify_tx.clone();
        let gen2 = generation;
        let owner2 = owner;
        let run_state2 = self.run.clone();
        let on_end: Box<dyn FnOnce(PlaybackEvent) + Send + 'static> = Box::new(move |ev| {
            // A naturally finished run no longer owns the LEDs. Without this
            // the owner stayed in `run` forever and every lower-priority
            // effect (BT_waiting after BT_intro, volume, gestures) was dropped.
            // A superseded run has a different generation and must not clear
            // the newer owner.
            if matches!(ev, PlaybackEvent::Finished) {
                let mut guard = run_state2.lock().expect("led run lock");
                if guard.as_ref().is_some_and(|r| r.generation == gen2) {
                    *guard = None;
                }
            }
            let _ = tx2.send(match ev {
                PlaybackEvent::Finished => LedNotify::Finished {
                    owner: owner2,
                    generation: gen2,
                },
                PlaybackEvent::Cancelled => LedNotify::Cancelled {
                    owner: owner2,
                    generation: gen2,
                },
            });
        });
        // Register the active run first (so off_after sees the new generation).
        *cur = Some(ActiveRun {
            owner,
            generation,
            cancel: cancel.clone(),
        });
        drop(cur);

        start(&leds, cancel, on_end);

        // `off_after_ms` shares the single scheduler; no per-animation timer thread.
        if let Some(ms) = off_after_ms {
            self.off_after(owner, ms);
        }
    }

    /// Watcher loop for deferred volume frames (call in a background thread).
    /// A deferred frame is shown only after the higher-priority run releases
    /// the LEDs, so it needs its own off timer just like an immediate frame.
    pub fn watch_deferred(self: &Arc<LedManager>, shutdown: Arc<AtomicBool>, volume_off_ms: u64) {
        loop {
            if shutdown.load(Ordering::SeqCst) {
                return;
            }
            // When no run is active and a volume frame is pending, apply it.
            let idle = self.run.lock().expect("led run lock").is_none();
            if idle {
                let pending = self.pending_volume.lock().expect("pending lock").take();
                if let Some(frame) = pending {
                    self.show_frame(LedOwner::Volume, frame);
                    self.off_after(LedOwner::Volume, volume_off_ms);
                    let _ = self.notify_tx.send(LedNotify::DeferredApplied);
                }
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::anim::parser::parse_json;
    use crate::led::device::{DryRunSink, Leds};
    use crate::led::gamma::Gamma;
    use crate::led::mapping::LedMap;
    use std::sync::mpsc::channel;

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

    fn anim(secs: f64) -> Arc<Animation> {
        let colors = vec!["\"#000000\""; 13].join(",");
        Arc::new(
            parse_json(
                &format!(r#"[{{"seconds": {secs}, "colors": [{colors}]}}]"#),
                "t.json",
            )
            .unwrap(),
        )
    }

    #[test]
    fn higher_priority_preempts_lower() {
        let (tx, rx) = channel();
        let m = LedManager::new(leds(), tx);
        // Long gesture anim running.
        m.run_animation(LedOwner::Gesture, anim(2.0), false, None);
        std::thread::sleep(Duration::from_millis(100));
        // BT event preempts it.
        m.run_animation(LedOwner::BtEvent, anim(0.05), false, None);
        let mut cancelled = false;
        let mut finished = false;
        while let Ok(n) = rx.recv_timeout(Duration::from_millis(1500)) {
            match n {
                LedNotify::Cancelled {
                    owner: LedOwner::Gesture,
                    ..
                } => cancelled = true,
                LedNotify::Finished {
                    owner: LedOwner::BtEvent,
                    ..
                } => finished = true,
                _ => {}
            }
            if cancelled && finished {
                break;
            }
        }
        assert!(
            cancelled && finished,
            "gesture cancelled={cancelled} bt finished={finished}"
        );
    }

    #[test]
    fn custom_owner_uses_explicit_priority_without_new_variant() {
        let ext = LedOwner::custom("extended_feature", 2).with_priority(1);
        assert_eq!(ext.id(), "extended_feature");
        assert_eq!(ext.priority(), 1);
        assert!(ext.priority() < LedOwner::Gesture.priority());
        assert_ne!(ext, LedOwner::Assistant);
    }

    #[test]
    fn lower_priority_request_is_deferred_dropped() {
        let (tx, _rx) = channel();
        let m = LedManager::new(leds(), tx);
        m.run_animation(LedOwner::PairingWaiting, anim(0.05), false, None);
        std::thread::sleep(Duration::from_millis(30));
        // Volume frame during higher-priority pairing: deferred, not shown.
        m.volume_frame([[9, 9, 9]; 13]);
        assert!(m.pending_volume.lock().unwrap().is_some());
    }

    #[test]
    fn deferred_volume_frame_turns_off_after_delay() {
        let (tx, rx) = channel();
        let m = LedManager::new(leds(), tx);
        // Assistant owns the LEDs while the spoken answer plays.
        m.run_animation(LedOwner::Assistant, anim(0.25), false, None);
        std::thread::sleep(Duration::from_millis(30));
        // Volume is deferred until the assistant releases the LEDs.
        m.volume_frame([[9, 9, 9]; 13]);
        assert!(m.pending_volume.lock().unwrap().is_some());

        let watcher = m.clone();
        let shutdown = Arc::new(AtomicBool::new(false));
        let watcher_shutdown = shutdown.clone();
        let handle = std::thread::Builder::new()
            .name("test-led-watcher".into())
            .spawn(move || watcher.watch_deferred(watcher_shutdown, 50))
            .unwrap();

        let mut applied = false;
        let mut off = false;
        while let Ok(n) = rx.recv_timeout(Duration::from_millis(1500)) {
            match n {
                LedNotify::DeferredApplied => applied = true,
                LedNotify::OffAfterFired { .. } if applied => off = true,
                _ => {}
            }
            if applied && off {
                break;
            }
        }
        shutdown.store(true, Ordering::SeqCst);
        handle.join().unwrap();
        assert!(applied, "deferred volume frame was not applied");
        assert!(off, "deferred volume frame had no off timer");
    }

    #[test]
    fn off_after_timer_cannot_kill_newer_animation() {
        let (tx, rx) = channel();
        let m = LedManager::new(leds(), tx);
        // Short anim with off_after 60ms.
        m.run_animation(LedOwner::Gesture, anim(0.02), false, Some(60));
        std::thread::sleep(Duration::from_millis(40));
        // New BT animation starts; the old off_after must not fire.
        m.run_animation(LedOwner::BtEvent, anim(0.3), false, None);
        let mut off_fired_for_old = false;
        while let Ok(n) = rx.recv_timeout(Duration::from_millis(1500)) {
            if let LedNotify::OffAfterFired { .. } = n {
                off_fired_for_old = true;
            }
        }
        assert!(!off_fired_for_old, "stale off_after timer must not fire");
    }

    #[test]
    fn assistant_preempts_gesture_and_can_be_cleared() {
        let (tx, rx) = channel();
        let m = LedManager::new(leds(), tx);
        let level = Arc::new(AtomicU32::new(0));
        m.run_animation(LedOwner::Gesture, anim(2.0), false, None);
        std::thread::sleep(Duration::from_millis(40));
        m.run_dynamic(LedOwner::Assistant, anim(0.5), level);
        m.clear_owner(LedOwner::Assistant);
        let mut gesture_cancelled = false;
        let mut assistant_cancelled = false;
        while let Ok(n) = rx.recv_timeout(Duration::from_millis(500)) {
            match n {
                LedNotify::Cancelled {
                    owner: LedOwner::Gesture,
                    ..
                } => gesture_cancelled = true,
                LedNotify::Cancelled {
                    owner: LedOwner::Assistant,
                    ..
                } => assistant_cancelled = true,
                _ => {}
            }
            if gesture_cancelled && assistant_cancelled {
                break;
            }
        }
        assert!(
            gesture_cancelled,
            "assistant must preempt a gesture animation"
        );
        assert!(assistant_cancelled, "clear_owner must stop the dynamic run");
    }

    #[test]
    fn finished_run_releases_ownership_for_lower_priority() {
        let (tx, rx) = channel();
        let m = LedManager::new(leds(), tx);
        // PairingIntro (priority 1) must not keep the LEDs hostage after it
        // ends naturally: BT_waiting (priority 2) has to start afterwards.
        m.run_animation(LedOwner::PairingIntro, anim(0.03), false, None);
        let mut intro_finished = false;
        while let Ok(n) = rx.recv_timeout(Duration::from_millis(2000)) {
            if matches!(
                n,
                LedNotify::Finished {
                    owner: LedOwner::PairingIntro,
                    ..
                }
            ) {
                intro_finished = true;
                break;
            }
        }
        assert!(intro_finished, "intro animation must report Finished");
        assert!(
            m.run.lock().unwrap().is_none(),
            "a finished run must release LED ownership"
        );

        m.run_animation(LedOwner::PairingWaiting, anim(0.03), false, None);
        let mut waiting_finished = false;
        while let Ok(n) = rx.recv_timeout(Duration::from_millis(2000)) {
            if matches!(
                n,
                LedNotify::Finished {
                    owner: LedOwner::PairingWaiting,
                    ..
                }
            ) {
                waiting_finished = true;
                break;
            }
        }
        assert!(
            waiting_finished,
            "lower-priority run must start after intro"
        );
    }

    #[test]
    fn same_class_replaces() {
        let (tx, rx) = channel();
        let m = LedManager::new(leds(), tx);
        m.run_animation(LedOwner::Gesture, anim(1.0), false, None);
        std::thread::sleep(Duration::from_millis(50));
        m.run_animation(LedOwner::Gesture, anim(0.05), false, None);
        let mut cancelled = false;
        while let Ok(n) = rx.recv_timeout(Duration::from_millis(1500)) {
            if let LedNotify::Cancelled {
                owner: LedOwner::Gesture,
                ..
            } = n
            {
                cancelled = true;
                break;
            }
        }
        assert!(cancelled, "same-class replacement cancels the previous run");
    }
}
