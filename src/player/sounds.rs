//! `SoundsLane`: FIFO worker for short UI sounds (spec 13.1).
//!
//! - own thread + own PulseAudio connection per sound (rate varies per asset);
//! - bounded queue (capacity 16); low-priority repeats are rejected;
//! - `sys_volume` is applied as a PCM gain here, and the stream is routed to
//!   `awsm_sink` instead of `master`: AVRCP/BT volume changes must never make
//!   UI sounds louder or quieter. `awsm_sink` is fixed at 100% and feeds the
//!   same `alsa_playback` hardware sink;
//! - volume feedback never overlaps itself: the stock asset is ~247 ms, so a
//!   coalescable request is dropped unless at least `COALESCE_MIN_INTERVAL`
//!   elapsed since the previous one. Nothing is left queued after rotation;
//! - never touches MusicLane; mixing happens in the PulseAudio server.

use std::collections::VecDeque;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, SyncSender, sync_channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::audio::decode::Decoder;
use crate::audio::pulse::PulseSimple;
use crate::config::{Config, load_sys_volume};
use crate::error::CapResult;
use crate::player::commands::{SoundCommand, SoundRequest};

pub const SOUNDS_QUEUE_CAPACITY: usize = 16;
/// Fixed-volume sink above `master`: AVRCP only changes `master`, so routing
/// UI sounds here keeps `sys_volume` independent of the BT stream volume.
const SYS_SINK: &str = "awsm_sink";
const CHUNK_FRAMES: usize = 4096;
/// Longer than `13_volume_touch.flac` (~247 ms) to prevent self-overlap and
/// the trailing "tick, tick, tick" after a rotate gesture.
pub const COALESCE_MIN_INTERVAL: Duration = Duration::from_millis(280);

/// Cloneable control handle for the assistant task. Every send path goes
/// through this type so `Clear` always stops playback and bumps the generation;
/// a raw `SyncSender` would let callers bypass either guarantee.
#[derive(Debug, Clone)]
pub struct SoundsLaneControl {
    tx: SyncSender<SoundCommand>,
    /// Shared with the worker so `Clear` also stops an in-flight `play_one`.
    clear: Arc<AtomicBool>,
    /// Incremented by `Clear`; older FIFO entries become invalid immediately.
    generation: Arc<AtomicU64>,
    last_coalesced: Arc<Mutex<Option<Instant>>>,
}

impl SoundsLaneControl {
    /// Enqueue a sound; missing stock assets are logged and skipped (spec
    /// 5.4: a missing sound must never kill the daemon). Coalescable feedback
    /// is rate-limited here (before the queue), so stale ticks cannot pile up
    /// and play after the finger already stopped.
    pub fn play(&self, req: SoundRequest) {
        if req.coalesce {
            let mut last = self
                .last_coalesced
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            let now = Instant::now();
            if last.is_some_and(|at| now.duration_since(at) < COALESCE_MIN_INTERVAL) {
                return;
            }
            *last = Some(now);
        }
        let cmd = SoundCommand::Play {
            req,
            generation: self.generation.load(Ordering::SeqCst),
        };
        if let Err(e) = self.tx.try_send(cmd) {
            match e {
                std::sync::mpsc::TrySendError::Full(_) => {
                    tracing::debug!("sounds queue full; request dropped");
                }
                std::sync::mpsc::TrySendError::Disconnected(_) => {
                    tracing::warn!("sounds lane disconnected; request dropped");
                }
            }
        }
    }

    /// Stop the current sound and drop every queued one (assistant TTS needs
    /// the speaker exclusively).
    ///
    /// The stop flag goes up before the generation bump, so a sound enqueued
    /// concurrently still carries the old generation and is dropped. The new
    /// generation invalidates the whole FIFO even if the bounded queue is full
    /// and the `Clear` marker cannot be queued — no blocking in async callers.
    pub fn clear(&self) {
        self.clear.store(true, Ordering::SeqCst);
        let generation = self.generation.fetch_add(1, Ordering::SeqCst) + 1;
        if let Err(e) = self.tx.try_send(SoundCommand::Clear { generation }) {
            tracing::debug!(error = %e, "sounds clear marker not queued; generation still invalidates the FIFO");
        }
    }
}

#[derive(Debug)]
pub struct SoundsLaneHandle {
    control: SoundsLaneControl,
    join: Option<std::thread::JoinHandle<()>>,
}

impl SoundsLaneHandle {
    pub fn play(&self, req: SoundRequest) {
        self.control.play(req);
    }

    pub fn clear(&self) {
        self.control.clear();
    }

    /// Full clear semantics for the assistant task.
    pub fn control(&self) -> SoundsLaneControl {
        self.control.clone()
    }

    pub fn shutdown(self) {
        // Close the command channel FIRST: the worker exits its `rx.recv()`
        // loop on `Disconnected`. Joining before dropping `tx` deadlocked the
        // daemon's Ctrl-C shutdown (the worker never saw the channel close;
        // device report 2026-11-21).
        let SoundsLaneHandle { control, join } = self;
        drop(control.tx);
        if let Some(join) = join {
            let _ = join.join();
        }
    }
}

fn play_one(cfg: &Config, path: &Path, name: &str, clear: &AtomicBool) -> CapResult<()> {
    let mut dec = Decoder::open(path).map_err(|e| {
        tracing::warn!(sound = name, error = %e, "sound decode failed");
        e
    })?;
    let spec = dec.spec();
    let pa = match PulseSimple::open_on_device(cfg, spec, "capsula-sounds", Some(SYS_SINK)) {
        Ok(pa) => pa,
        Err(e) => {
            tracing::warn!(error = %e, sink = SYS_SINK, "fixed sys sink unavailable; using default sink");
            PulseSimple::open(cfg, spec, "capsula-sounds")?
        }
    };
    // Re-read per sound: the operator can edit sys_volume with vi over adb
    // without restarting the daemon.
    let sys_volume = load_sys_volume(cfg);
    loop {
        // Do NOT reset the flag here: the worker resets it only on the Clear
        // marker. Dropping it early would let stale FIFO sounds play again.
        if clear.load(Ordering::SeqCst) {
            tracing::debug!(sound = name, "sounds lane cleared during playback");
            return Ok(());
        }
        match dec.next_chunk(CHUNK_FRAMES) {
            Ok(Some(mut chunk)) => {
                chunk.apply_gain(sys_volume);
                pa.write_chunk(&chunk)?;
            }
            Ok(None) => break,
            Err(e) => return Err(e),
        }
    }
    dec.finalize();
    pa.drain()?;
    Ok(())
}

/// Start the SoundsLane worker thread.
pub fn start(cfg: Arc<Config>) -> CapResult<SoundsLaneHandle> {
    let (tx, rx): (SyncSender<SoundCommand>, Receiver<SoundCommand>) =
        sync_channel(SOUNDS_QUEUE_CAPACITY);
    let clear = Arc::new(AtomicBool::new(false));
    let generation = Arc::new(AtomicU64::new(0));
    let control = SoundsLaneControl {
        tx,
        clear: clear.clone(),
        generation: generation.clone(),
        last_coalesced: Arc::new(Mutex::new(None)),
    };
    let join = std::thread::Builder::new()
        .name("sounds-lane".into())
        .spawn(move || worker(cfg, rx, clear, generation))
        .map_err(crate::error::CapError::other)?;
    Ok(SoundsLaneHandle {
        control,
        join: Some(join),
    })
}

fn worker(
    cfg: Arc<Config>,
    rx: Receiver<SoundCommand>,
    clear: Arc<AtomicBool>,
    generation: Arc<AtomicU64>,
) {
    worker_with(cfg, rx, clear, generation, play_one);
}

/// Testable worker body: `play` is injectable so a regression test can fill
/// the queue without touching PulseAudio.
fn worker_with<F>(
    cfg: Arc<Config>,
    rx: Receiver<SoundCommand>,
    clear: Arc<AtomicBool>,
    generation: Arc<AtomicU64>,
    mut play: F,
) where
    F: FnMut(&Config, &Path, &str, &AtomicBool) -> CapResult<()>,
{
    // Coalescing window: skip a duplicate coalescable sound queued back-to-back.
    let mut pending: VecDeque<String> = VecDeque::new();
    let mut seen_generation = generation.load(Ordering::SeqCst);
    loop {
        // Drain the queue first (bounded FIFO): coalesce repeats.
        let cmd = match rx.try_recv() {
            Ok(c) => c,
            Err(std::sync::mpsc::TryRecvError::Empty) => match rx.recv() {
                Ok(c) => c,
                Err(_) => return,
            },
            Err(std::sync::mpsc::TryRecvError::Disconnected) => return,
        };
        let current = generation.load(Ordering::SeqCst);
        match cmd {
            SoundCommand::Clear { generation } => {
                if generation == current {
                    clear.store(false, Ordering::SeqCst);
                    pending.clear();
                    seen_generation = generation;
                }
            }
            SoundCommand::Play { req, generation } => {
                if generation != current {
                    tracing::debug!(sound = %req.name, "sounds lane clear drops queued sound");
                    continue;
                }
                if generation != seen_generation {
                    // A clear whose marker did not fit the bounded queue: the
                    // first sound of the new generation resets the stop flag.
                    clear.store(false, Ordering::SeqCst);
                    pending.clear();
                    seen_generation = generation;
                }
                if req.coalesce && pending.iter().any(|n| *n == req.name) {
                    continue;
                }
                pending.push_back(req.name.clone());
                let path = cfg.asset_path(&req.name);
                let result = play(&cfg, &path, &req.name, &clear);
                match result {
                    Ok(()) => {
                        pending.pop_front();
                    }
                    Err(e) => {
                        pending.pop_front();
                        tracing::warn!(sound = %req.name, error = %e, "sound playback failed");
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc::{RecvTimeoutError, channel, sync_channel};
    use std::time::{Duration, Instant};

    /// Regression: the old code set the flag first but used `try_send` for the
    /// marker. With a full FIFO the marker was lost, the flag was swapped off
    /// after the in-flight sound, and stale `Play` commands played afterwards.
    #[test]
    fn clear_drops_full_queue_and_keeps_new_sounds() {
        let (tx, rx) = sync_channel(SOUNDS_QUEUE_CAPACITY);
        let clear = Arc::new(AtomicBool::new(false));
        let generation = Arc::new(AtomicU64::new(0));
        let (started_tx, started_rx) = channel();
        let (resume_tx, resume_rx) = channel();
        let (played_tx, played_rx) = channel();
        let first = Arc::new(AtomicBool::new(true));

        let worker_clear = clear.clone();
        let worker_generation = generation.clone();
        let worker_first = first.clone();
        let join = std::thread::spawn(move || {
            worker_with(
                Arc::new(Config::default()),
                rx,
                worker_clear,
                worker_generation,
                |_cfg, _path, name, clear| {
                    if worker_first.swap(false, Ordering::SeqCst) {
                        started_tx.send(()).unwrap();
                        resume_rx.recv().unwrap();
                    }
                    played_tx.send(name.to_string()).unwrap();
                    if clear.load(Ordering::SeqCst) {
                        return Ok(());
                    }
                    Ok(())
                },
            );
        });

        // The worker is parked inside the first sound, so exactly 16 more
        // commands fill the bounded FIFO.
        tx.send(SoundCommand::Play {
            req: SoundRequest::new("in-flight"),
            generation: 0,
        })
        .unwrap();
        started_rx.recv().unwrap();
        for i in 0..SOUNDS_QUEUE_CAPACITY {
            tx.send(SoundCommand::Play {
                req: SoundRequest::new(format!("stale-{i}")),
                generation: 0,
            })
            .unwrap();
        }

        let control = SoundsLaneControl {
            tx: tx.clone(),
            clear: clear.clone(),
            generation: generation.clone(),
            last_coalesced: Arc::new(Mutex::new(None)),
        };
        // Must not block even with a completely full FIFO.
        control.clear();
        assert!(clear.load(Ordering::SeqCst), "clear flag was not raised");
        resume_tx.send(()).unwrap();
        assert_eq!(
            played_rx.recv_timeout(Duration::from_secs(2)).unwrap(),
            "in-flight"
        );

        // The full FIFO drains first; retry the new-generation sound until a
        // slot is available instead of making clear() block the caller.
        let deadline = Instant::now() + Duration::from_secs(2);
        loop {
            control.play(SoundRequest::new("after-clear"));
            match played_rx.recv_timeout(Duration::from_millis(10)) {
                Ok(name) => {
                    assert_eq!(name, "after-clear");
                    break;
                }
                Err(RecvTimeoutError::Timeout) if Instant::now() < deadline => continue,
                Err(e) => panic!("post-clear sound did not play: {e}"),
            }
        }

        drop(control);
        drop(tx);
        join.join().unwrap();

        assert!(
            played_rx.try_iter().next().is_none(),
            "no stale FIFO sound may start after clear"
        );
        assert!(
            !clear.load(Ordering::SeqCst),
            "the new generation must reset the stop flag"
        );
    }
}
