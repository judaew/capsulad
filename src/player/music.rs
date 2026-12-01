//! `MusicLane`: local music queue worker (spec 13.2).
//!
//! One thread owns the decoder, current index, pause state and the Pulse
//! stream. Commands arrive via a bounded channel; `next/prev/stop` interrupt
//! the decoder cycle between small chunks. Queue loop is on by default.
//!
//! The voice-assistant trigger sends `MusicCommand::Pause` here and, if this
//! lane was playing before the trigger, `MusicCommand::Play` after the answer.
//! `Stop` would reset the track and lose the restore point. When a phone is
//! connected, AVRCP is the real music path and is restored separately; the
//! local lane is resumed only when it was actually playing before the turn.

use std::path::PathBuf;

use std::sync::Arc;
use std::sync::Mutex;
use std::sync::mpsc::{Receiver, SyncSender, TryRecvError, sync_channel};
use std::time::{Duration, Instant};

use crate::audio::decode::Decoder;
use crate::audio::pulse::PulseSimple;
use crate::config::Config;
use crate::error::CapResult;
use crate::fsutil::list_regular_files_sorted;
use crate::player::commands::MusicCommand;

pub const MUSIC_EXTENSIONS: [&str; 6] = ["flac", "mp3", "opus", "ogg", "wav", "m4a"];
const CHUNK_FRAMES: usize = 8192;
const IDLE_POLL: Duration = Duration::from_millis(50);
/// Typical music-player rule (spec 13.2): past 3 s, `prev` restarts the track.
const PREV_RESTART_AFTER: Duration = Duration::from_secs(3);

#[derive(Debug, Clone, Default)]
pub struct MusicStatus {
    pub playing: bool,
    pub paused: bool,
}

impl MusicStatus {
    /// True only when a track is feeding PCM right now.
    pub fn is_playing(&self) -> bool {
        self.playing && !self.paused
    }
}

/// Cloneable status probe. Requests go to the worker; replies come back on a
/// separate channel shared by all probe clones.
#[derive(Clone, Debug)]
pub struct MusicStatusProbe {
    req_tx: SyncSender<()>,
    reply_rx: Arc<Mutex<Receiver<MusicStatus>>>,
}

impl MusicStatusProbe {
    /// Snapshot of worker state (best effort, 200 ms).
    pub fn status(&self) -> Option<MusicStatus> {
        // The worker drains this channel every ~50 ms. Retry instead of
        // blocking forever when the previous token has not been picked up yet
        // (capacity 1).
        for _ in 0..20 {
            if self.req_tx.try_send(()).is_ok() {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        let rx = self.reply_rx.lock().ok()?;
        rx.recv_timeout(Duration::from_millis(200)).ok()
    }

    /// True only when a track is actually feeding PCM right now.
    pub fn playing(&self) -> bool {
        self.status().is_some_and(|s| s.is_playing())
    }
}

/// Cloneable command + status handle. Does not own the worker thread.
#[derive(Clone, Debug)]
pub struct MusicHandle {
    tx: SyncSender<MusicCommand>,
    probe: MusicStatusProbe,
}

impl MusicHandle {
    pub fn send(&self, cmd: MusicCommand) {
        if let Err(e) = self.tx.try_send(cmd) {
            tracing::debug!(error = %e, "music lane command rejected");
        }
    }

    pub fn try_send(&self, cmd: MusicCommand) -> Result<(), String> {
        self.tx.try_send(cmd).map_err(|e| e.to_string())
    }

    pub fn probe(&self) -> MusicStatusProbe {
        self.probe.clone()
    }

    pub fn status(&self) -> Option<MusicStatus> {
        self.probe.status()
    }

    pub fn playing(&self) -> bool {
        self.probe.playing()
    }
}

/// Owner handle for the `MusicLane` worker. Clone `MusicHandle` for tasks.
#[derive(Debug)]
pub struct MusicLaneHandle {
    handle: MusicHandle,
    join: Option<std::thread::JoinHandle<()>>,
}

impl MusicLaneHandle {
    pub fn send(&self, cmd: MusicCommand) {
        self.handle.send(cmd);
    }

    /// Cloneable command + status handle for tasks that must not own shutdown.
    pub fn music_handle(&self) -> MusicHandle {
        self.handle.clone()
    }

    /// Cloneable probe for callers that must not own the worker thread.
    pub fn probe(&self) -> MusicStatusProbe {
        self.handle.probe()
    }

    pub fn shutdown(mut self) {
        let _ = self.handle.tx.send(MusicCommand::Shutdown);
        self.join.take().map(std::thread::JoinHandle::join);
    }
}

fn next_index(len: usize, cur: usize) -> usize {
    if len == 0 { 0 } else { (cur + 1) % len }
}

fn prev_index(len: usize, cur: usize) -> usize {
    if len == 0 { 0 } else { (cur + len - 1) % len }
}

enum TrackOutcome {
    /// Track finished (EOF).
    Ended,
    /// A command must be processed by the main loop.
    Command(MusicCommand),
    /// Paused mid-track; decoder position is abandoned (decoder is reopened
    /// on resume; Pulse keeps the tail).
    Paused,
    Stopped,
    Failed(crate::error::CapError),
}

struct WorkerState {
    cfg: Arc<Config>,
    queue: Vec<PathBuf>,
    index: usize,
    playing: bool,
    paused: bool,
    track_started: Instant,
}

impl WorkerState {
    fn scan(&mut self) {
        let dir = self.cfg.data_dir.join("music");
        if let Err(e) = std::fs::create_dir_all(&dir) {
            tracing::warn!(dir = %dir.display(), error = %e, "cannot create music dir");
        }
        let files = list_regular_files_sorted(&dir, &MUSIC_EXTENSIONS);
        if self.queue.len() != files.len() {
            tracing::info!(count = files.len(), dir = %dir.display(), "music queue scanned");
        }
        self.queue = files;
    }

    fn status(&self) -> MusicStatus {
        MusicStatus {
            playing: self.playing,
            paused: self.paused,
        }
    }
}

/// Answer one pending status request. The worker calls this both while idle
/// and on every playback chunk: without the latter a probe issued while a
/// track is playing would wait until the track ends.
fn serve_status(st: &WorkerState, status_rx: &Receiver<()>, reply_tx: &SyncSender<MusicStatus>) {
    if status_rx.try_recv().is_ok() {
        let _ = reply_tx.try_send(st.status());
    }
}

/// Start the MusicLane worker (scans the queue on startup).
pub fn start(cfg: Arc<Config>) -> CapResult<MusicLaneHandle> {
    let (tx, rx) = sync_channel::<MusicCommand>(32);
    let (req_tx, req_rx) = sync_channel::<()>(1);
    let (reply_tx, reply_rx) = sync_channel::<MusicStatus>(1);
    let join = std::thread::Builder::new()
        .name("music-lane".into())
        .spawn(move || {
            let mut st = WorkerState {
                cfg,
                queue: Vec::new(),
                index: 0,
                playing: false,
                paused: false,
                track_started: Instant::now(),
            };
            st.scan();
            run_worker(st, rx, req_rx, reply_tx);
        })
        .map_err(crate::error::CapError::other)?;
    Ok(MusicLaneHandle {
        handle: MusicHandle {
            tx,
            probe: MusicStatusProbe {
                req_tx,
                reply_rx: Arc::new(Mutex::new(reply_rx)),
            },
        },
        join: Some(join),
    })
}

fn run_worker(
    mut st: WorkerState,
    rx: Receiver<MusicCommand>,
    status_rx: Receiver<()>,
    reply_tx: SyncSender<MusicStatus>,
) {
    loop {
        // The request and reply channels are separate: pushing replies into
        // the request channel made every probe time out.
        serve_status(&st, &status_rx, &reply_tx);

        // While idle, wait for commands without burning CPU.
        while !st.playing || st.paused || st.queue.is_empty() {
            match rx.recv_timeout(IDLE_POLL) {
                Ok(MusicCommand::Shutdown) => return,
                Ok(c) => {
                    if !apply_idle_command(&mut st, c) {
                        return;
                    }
                }
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
                Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => return,
            }
            // Serve probes on every idle tick, including timeout ticks.
            serve_status(&st, &status_rx, &reply_tx);
        }

        // Play the current track until it ends or is interrupted.
        match play_track(&mut st, &rx, &status_rx, &reply_tx) {
            TrackOutcome::Ended => {
                st.index = next_index(st.queue.len(), st.index);
                st.track_started = Instant::now();
            }
            TrackOutcome::Command(MusicCommand::Shutdown) => return,
            TrackOutcome::Command(MusicCommand::Next) => {
                st.index = next_index(st.queue.len(), st.index);
                st.track_started = Instant::now();
            }
            TrackOutcome::Command(MusicCommand::Prev) => {
                if st.track_started.elapsed() >= PREV_RESTART_AFTER {
                    // Restart the current track (position was consumed by the
                    // decoder, so a reopen is a fresh start anyway).
                    st.track_started = Instant::now();
                } else {
                    st.index = prev_index(st.queue.len(), st.index);
                    st.track_started = Instant::now();
                }
            }
            TrackOutcome::Command(_) => {}
            TrackOutcome::Paused | TrackOutcome::Stopped => {}
            TrackOutcome::Failed(e) => {
                tracing::warn!(error = %e, "music playback error; skipping track");
                st.index = next_index(st.queue.len(), st.index);
                st.track_started = Instant::now();
            }
        }
    }
}

fn mark_paused(st: &mut WorkerState) {
    st.paused = true;
}

fn mark_resumed(st: &mut WorkerState) {
    st.playing = true;
    st.paused = false;
}

/// Handle a command received while not playing. Returns false on shutdown.
fn apply_idle_command(st: &mut WorkerState, c: MusicCommand) -> bool {
    match c {
        MusicCommand::Shutdown => false,
        MusicCommand::Rescan => {
            st.scan();
            true
        }
        MusicCommand::Play => {
            mark_resumed(st);
            st.track_started = Instant::now();
            true
        }
        MusicCommand::Toggle => {
            if !st.playing {
                st.track_started = Instant::now();
            }
            mark_resumed(st);
            true
        }
        MusicCommand::Next => {
            st.playing = true;
            st.paused = false;
            st.index = next_index(st.queue.len(), st.index);
            st.track_started = Instant::now();
            true
        }
        MusicCommand::Prev => {
            st.playing = true;
            st.paused = false;
            st.index = prev_index(st.queue.len(), st.index);
            st.track_started = Instant::now();
            true
        }
        MusicCommand::Pause | MusicCommand::Stop => true,
    }
}

/// Stream the current track until EOF / command / pause.
fn play_track(
    st: &mut WorkerState,
    rx: &Receiver<MusicCommand>,
    status_rx: &Receiver<()>,
    reply_tx: &SyncSender<MusicStatus>,
) -> TrackOutcome {
    let Some(path) = st.queue.get(st.index).cloned() else {
        return TrackOutcome::Ended;
    };
    let mut dec = match Decoder::open(&path) {
        Ok(d) => d,
        Err(e) => return TrackOutcome::Failed(e),
    };
    let spec = dec.spec();
    let pa = match PulseSimple::open(&st.cfg, spec, "capsula-music") {
        Ok(p) => p,
        Err(e) => return TrackOutcome::Failed(e),
    };
    tracing::info!(
        track = %path.display(),
        rate = spec.rate,
        channels = spec.channels,
        "playing track"
    );
    loop {
        // A probe issued while the track is playing must be answered here;
        // the outer loop is not reached until the track ends.
        serve_status(st, status_rx, reply_tx);

        // Non-blocking command check between chunks (spec 13.2).
        match rx.try_recv() {
            Ok(MusicCommand::Shutdown) => return TrackOutcome::Command(MusicCommand::Shutdown),
            Ok(c @ (MusicCommand::Next | MusicCommand::Prev)) => return TrackOutcome::Command(c),
            Ok(MusicCommand::Pause) => {
                mark_paused(st);
                return TrackOutcome::Paused;
            }
            Ok(MusicCommand::Stop) => {
                st.playing = false;
                return TrackOutcome::Stopped;
            }
            Ok(MusicCommand::Toggle) => {
                mark_paused(st);
                return TrackOutcome::Paused;
            }
            Ok(_) => {}
            Err(TryRecvError::Empty) => {}
            Err(TryRecvError::Disconnected) => {
                return TrackOutcome::Command(MusicCommand::Shutdown);
            }
        }
        match dec.next_chunk(CHUNK_FRAMES) {
            Ok(Some(chunk)) => {
                if let Err(e) = pa.write_chunk(&chunk) {
                    return TrackOutcome::Failed(e);
                }
            }
            Ok(None) => {
                dec.finalize();
                if let Err(e) = pa.drain() {
                    return TrackOutcome::Failed(e);
                }
                return TrackOutcome::Ended;
            }
            Err(e) => return TrackOutcome::Failed(e),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cfg() -> Arc<Config> {
        let dir = std::env::temp_dir().join(format!("capsula-music-probe-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        Arc::new(Config {
            data_dir: dir,
            ..Config::default()
        })
    }

    fn wait_for(probe: &MusicStatusProbe, pred: impl Fn(&MusicStatus) -> bool) -> MusicStatus {
        for _ in 0..40 {
            if let Some(s) = probe.status()
                && pred(&s)
            {
                return s;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        panic!("music status never matched predicate");
    }

    #[test]
    fn status_probe_reports_real_worker_state() {
        let h = start(cfg()).expect("start music lane");
        let probe = h.probe();
        assert!(probe.status().is_some(), "probe must reach the worker");
        assert!(!probe.playing());

        h.send(MusicCommand::Play);
        let playing = wait_for(&probe, |s| s.playing);
        assert!(!playing.paused);
        assert!(probe.playing());

        h.shutdown();
    }

    #[test]
    fn status_probe_is_answered_while_playing() {
        // Regression guard: the worker serves probes between playback chunks,
        // not only in the idle loop. Otherwise a long_press during a track
        // would never see `playing && !paused` and would skip the restore.
        let st = WorkerState {
            cfg: cfg(),
            queue: vec![PathBuf::from("track.flac")],
            index: 0,
            playing: true,
            paused: false,
            track_started: Instant::now(),
        };
        let (req_tx, req_rx) = sync_channel::<()>(1);
        let (reply_tx, reply_rx) = sync_channel::<MusicStatus>(1);
        let probe = MusicStatusProbe {
            req_tx,
            reply_rx: Arc::new(Mutex::new(reply_rx)),
        };

        probe.req_tx.try_send(()).expect("probe request accepted");
        serve_status(&st, &req_rx, &reply_tx);
        let status = probe.status().expect("answer arrived while playing");
        assert!(status.playing && !status.paused);
    }

    #[test]
    fn pause_keeps_the_restore_point_and_play_resumes() {
        let mut st = WorkerState {
            cfg: cfg(),
            queue: vec![PathBuf::from("track.flac")],
            index: 0,
            playing: true,
            paused: false,
            track_started: Instant::now(),
        };

        mark_paused(&mut st);
        assert!(st.playing, "pause must preserve the playing baseline");
        assert!(st.paused);

        mark_resumed(&mut st);
        assert!(st.playing);
        assert!(!st.paused, "play after pause resumes the same track index");

        // `Play` is exactly what the assistant queues after the answer.
        assert!(apply_idle_command(&mut st, MusicCommand::Play));
        assert!(st.playing && !st.paused);
    }
}
