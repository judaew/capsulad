//! Live evdev reader threads + raw `input_event` file playback (spec 11.6).

use std::os::fd::AsRawFd;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use crate::config::Config;
use crate::error::{CapError, CapResult};
use crate::touch::contact::{RawEvent, EV_SYN, SYN_REPORT};
use crate::touch::discovery::FoundDevice;
use crate::touch::gestures::Gesture;
use crate::touch::mic::MicTracker;
use crate::touch::session::SessionTracker;

/// Everything the reader threads forward to the daemon / CLI.
#[derive(Debug, Clone, PartialEq)]
pub enum TouchStreamEvent {
    Gesture(Gesture),
    Mic(crate::touch::mic::MicSwitchEvent),
    DeviceLost(String),
}

fn now_epoch_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn to_raw(e: &evdev::InputEvent) -> RawEvent {
    let t = e.timestamp();
    let ts_ms = t
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or_else(|_| now_epoch_ms());
    RawEvent {
        r#type: e.event_type().0,
        code: e.code(),
        value: e.value(),
        ts_ms,
    }
}

/// evdev 0.13 has no `set_blocking`; toggle O_NONBLOCK via fcntl.
fn set_nonblocking(dev: &evdev::Device, enable: bool) {
    use std::os::fd::AsRawFd;
    let fd = dev.as_raw_fd();
    unsafe {
        let flags = libc::fcntl(fd, libc::F_GETFL, 0);
        if flags < 0 {
            return;
        }
        let new_flags = if enable {
            flags | libc::O_NONBLOCK
        } else {
            flags & !libc::O_NONBLOCK
        };
        libc::fcntl(fd, libc::F_SETFL, new_flags);
    }
}

fn ts_ms(sec: i64, usec: i64) -> u64 {
    let v = sec as i128 * 1000 + usec as i128 / 1000;
    if v < 0 {
        0
    } else {
        v as u64
    }
}

/// Shared pipeline: session-based gesture recognition + mic tracking.
#[derive(Debug)]
pub struct TouchPipeline {
    pub sessions: SessionTracker,
    pub mic: MicTracker,
    last_event_ts: u64,
}

impl TouchPipeline {
    pub fn new(cfg: &Config, axes: Option<crate::touch::transform::Axes>) -> TouchPipeline {
        let gcfg = crate::touch::gestures::GestureConfig::from_axes(cfg, axes.as_ref());
        TouchPipeline {
            sessions: SessionTracker::new(gcfg, axes),
            mic: MicTracker::default(),
            last_event_ts: now_epoch_ms(),
        }
    }

    /// Feed one raw batch (already one SYN_REPORT frame or a mic event chunk).
    pub fn feed_batch(&mut self, batch: &[RawEvent]) -> Vec<TouchStreamEvent> {
        let mut out = Vec::new();
        for mic_ev in self.mic.process_batch(batch) {
            out.push(TouchStreamEvent::Mic(mic_ev));
        }
        if let Some(last) = batch.last() {
            self.last_event_ts = last.ts_ms;
        }
        for g in self.sessions.feed_frame(batch) {
            out.push(TouchStreamEvent::Gesture(g));
        }
        for g in self.sessions.tick(self.last_event_ts) {
            out.push(TouchStreamEvent::Gesture(g));
        }
        out
    }

    /// Deterministic tick for tests and file playback. `now` is in the same
    /// epoch-ms domain as the raw event timestamps.
    pub fn tick_at(&mut self, now: u64) -> Vec<TouchStreamEvent> {
        self.sessions
            .tick(now)
            .into_iter()
            .map(TouchStreamEvent::Gesture)
            .collect()
    }

    /// Wall-clock tick for quiet-period flushes.
    pub fn tick_wallclock(&mut self) -> Vec<TouchStreamEvent> {
        self.tick_at(now_epoch_ms())
    }

    /// Final flush for file playback: close the trailing session and pending
    /// taps past the last recorded event.
    pub fn flush_final(&mut self) -> Vec<TouchStreamEvent> {
        self.sessions
            .flush_final()
            .into_iter()
            .map(TouchStreamEvent::Gesture)
            .collect()
    }
}

/// Raw Linux input_event record: little-endian 64-bit ABI
/// (timeval: i64 sec + i64 usec, then u16 type, u16 code, i32 value = 24 B).
pub const RAW_RECORD_SIZE: usize = 24;

pub fn read_raw_events(file: &Path) -> CapResult<Vec<RawEvent>> {
    let data = std::fs::read(file)
        .map_err(|e| CapError::Evdev(format!("read {}: {e}", file.display())))?;
    let mut out = Vec::with_capacity(data.len() / RAW_RECORD_SIZE);
    let complete = data.len() - data.len() % RAW_RECORD_SIZE;
    if complete != data.len() {
        tracing::warn!(
            file = %file.display(),
            bytes = data.len() - complete,
            "truncated trailing record; treating as clean EOF"
        );
    }
    for chunk in data[..complete].chunks_exact(RAW_RECORD_SIZE) {
        let sec = i64::from_le_bytes(chunk[0..8].try_into().unwrap());
        let usec = i64::from_le_bytes(chunk[8..16].try_into().unwrap());
        let ty = u16::from_le_bytes(chunk[16..18].try_into().unwrap());
        let code = u16::from_le_bytes(chunk[18..20].try_into().unwrap());
        let value = i32::from_le_bytes(chunk[20..24].try_into().unwrap());
        out.push(RawEvent {
            r#type: ty,
            code,
            value,
            ts_ms: ts_ms(sec, usec),
        });
    }
    Ok(out)
}

/// Split raw events into SYN_REPORT batches and feed the pipeline; used by
/// `touchctl --file` and tests.
pub fn feed_raw_events(pipeline: &mut TouchPipeline, events: &[RawEvent]) -> Vec<TouchStreamEvent> {
    let mut out = Vec::new();
    let mut batch: Vec<RawEvent> = Vec::new();
    for ev in events {
        batch.push(*ev);
        if ev.r#type == EV_SYN && ev.code == SYN_REPORT {
            out.extend(pipeline.feed_batch(&batch));
            batch.clear();
        }
    }
    // Trailing events without SYN_REPORT: dropped (incomplete frame).
    out.extend(pipeline.flush_final());
    out
}

/// Blocking touch reader thread: poll with timeout so tap windows flush even
/// without new events; reports `DeviceLost` on I/O errors.
pub fn spawn_touch_reader(
    found: FoundDevice,
    cfg: Config,
    tx: Sender<TouchStreamEvent>,
    shutdown: Arc<AtomicBool>,
) -> std::thread::JoinHandle<()> {
    std::thread::Builder::new()
        .name("touch-reader".into())
        .spawn(move || {
            run_reader(found, &cfg, tx, shutdown);
        })
        .expect("spawn touch reader")
}

/// Mic switch reader thread. Like the touch reader it polls with a short
/// timeout: a blocking `fetch_events()` cannot observe `shutdown`, so a
/// replaced generation used to leave an old reader (and its bridge) alive.
pub fn spawn_mic_reader(
    found: FoundDevice,
    tx: Sender<TouchStreamEvent>,
    shutdown: Arc<AtomicBool>,
) -> std::thread::JoinHandle<()> {
    std::thread::Builder::new()
        .name("mic-reader".into())
        .spawn(move || {
            let mut mic = MicTracker::default();
            let mut dev = match evdev::Device::open(&found.path) {
                Ok(d) => d,
                Err(e) => {
                    let _ = tx.send(TouchStreamEvent::DeviceLost(format!(
                        "mic open: {e} ({} {})",
                        found.path.display(),
                        found.name
                    )));
                    return;
                }
            };
            set_nonblocking(&dev, true);
            let fd = dev.as_raw_fd();
            loop {
                if shutdown.load(Ordering::SeqCst) {
                    return;
                }
                let mut pfd = libc::pollfd {
                    fd,
                    events: libc::POLLIN,
                    revents: 0,
                };
                let rc = unsafe { libc::poll(&mut pfd, 1, 20) };
                if rc < 0 {
                    let err = std::io::Error::last_os_error();
                    if err.kind() == std::io::ErrorKind::Interrupted {
                        continue;
                    }
                    let _ = tx.send(TouchStreamEvent::DeviceLost(format!(
                        "mic poll {}: {err}",
                        found.path.display()
                    )));
                    return;
                }
                if rc > 0 {
                    if let Some(reason) = poll_loss_reason(pfd.revents) {
                        let _ = tx.send(TouchStreamEvent::DeviceLost(format!(
                            "mic poll {} revents={reason}",
                            found.path.display()
                        )));
                        return;
                    }
                    if pfd.revents & libc::POLLIN != 0 {
                        match dev.fetch_events() {
                            Ok(it) => {
                                for event in it {
                                    let raw = [to_raw(&event)];
                                    for ev in mic.process_batch(&raw) {
                                        if tx.send(TouchStreamEvent::Mic(ev)).is_err() {
                                            return;
                                        }
                                    }
                                }
                            }
                            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {}
                            Err(e) => {
                                let _ = tx.send(TouchStreamEvent::DeviceLost(format!(
                                    "mic fetch {}: {e}",
                                    found.path.display()
                                )));
                                return;
                            }
                        }
                    }
                }
            }
        })
        .expect("spawn mic reader")
}

/// `poll()` reports errors and hangs in `revents`, not as a negative return.
/// Turn them into a named reason so `DeviceLost` is immediate and diagnostic.
fn poll_loss_reason(revents: libc::c_short) -> Option<String> {
    let mut flags = Vec::new();
    if revents & libc::POLLERR != 0 {
        flags.push("POLLERR");
    }
    if revents & libc::POLLHUP != 0 {
        flags.push("POLLHUP");
    }
    if revents & libc::POLLNVAL != 0 {
        flags.push("POLLNVAL");
    }
    (!flags.is_empty()).then(|| flags.join("|"))
}

fn run_reader(
    found: FoundDevice,
    cfg: &Config,
    tx: Sender<TouchStreamEvent>,
    shutdown: Arc<AtomicBool>,
) {
    let mut dev = match evdev::Device::open(&found.path) {
        Ok(d) => d,
        Err(e) => {
            let _ = tx.send(TouchStreamEvent::DeviceLost(format!(
                "touch open: {e} ({} {})",
                found.path.display(),
                found.name
            )));
            return;
        }
    };
    set_nonblocking(&dev, true);
    let mut pipeline = TouchPipeline::new(cfg, found.axes);
    let fd = dev.as_raw_fd();
    loop {
        if shutdown.load(Ordering::SeqCst) {
            return;
        }
        // Poll up to 20 ms: quiet periods still flush tap windows.
        let mut pfd = libc::pollfd {
            fd,
            events: libc::POLLIN,
            revents: 0,
        };
        let rc = unsafe { libc::poll(&mut pfd, 1, 20) };
        if rc < 0 {
            let err = std::io::Error::last_os_error();
            if err.kind() == std::io::ErrorKind::Interrupted {
                continue;
            }
            let _ = tx.send(TouchStreamEvent::DeviceLost(format!(
                "touch poll {}: {err}",
                found.path.display()
            )));
            return;
        }
        if rc > 0 {
            if let Some(reason) = poll_loss_reason(pfd.revents) {
                let _ = tx.send(TouchStreamEvent::DeviceLost(format!(
                    "touch poll {} revents={reason}",
                    found.path.display()
                )));
                return;
            }
            // POLLPRI (or another non-data event) does not mean readable input;
            // let the wallclock tick run and poll again.
            if pfd.revents & libc::POLLIN != 0 {
                let mut batch: Vec<RawEvent> = Vec::new();
                match dev.fetch_events() {
                    Ok(it) => {
                        for event in it {
                            batch.push(to_raw(&event));
                        }
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {}
                    Err(e) => {
                        let _ = tx.send(TouchStreamEvent::DeviceLost(format!(
                            "touch fetch {}: {e}",
                            found.path.display()
                        )));
                        return;
                    }
                }
                if !batch.is_empty() {
                    for ev in pipeline.feed_batch(&batch) {
                        if tx.send(ev).is_err() {
                            return;
                        }
                    }
                }
            }
        }
        for ev in pipeline.tick_wallclock() {
            if tx.send(ev).is_err() {
                return;
            }
        }
    }
}

/// Synchronous raw-file playback (spec 11.6): `touchctl --file rec.bin`.
pub fn play_file(cfg: &Config, file: &Path, tx: &Sender<TouchStreamEvent>) -> CapResult<usize> {
    play_file_with_axes(cfg, file, None, tx)
}

/// Replay with the device axis ranges. Without them the swap+invert transform
/// is missing and vertical swipes/rotate direction come out mirrored.
pub fn play_file_with_axes(
    cfg: &Config,
    file: &Path,
    axes: Option<crate::touch::transform::Axes>,
    tx: &Sender<TouchStreamEvent>,
) -> CapResult<usize> {
    let events = read_raw_events(file)?;
    let n = events.len();
    let mut pipeline = TouchPipeline::new(cfg, axes);
    for ev in feed_raw_events(&mut pipeline, &events) {
        let _ = tx.send(ev);
    }
    Ok(n)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::touch::contact::{
        ABS_MT_POSITION_X, ABS_MT_POSITION_Y, ABS_MT_TRACKING_ID, BTN_TOUCH, EV_ABS, EV_KEY,
        EV_SYN, SYN_REPORT,
    };
    use crate::touch::gestures::Gesture;
    use std::sync::mpsc::channel;

    fn ev(t: u16, c: u16, v: i32, ts: u64) -> RawEvent {
        RawEvent {
            r#type: t,
            code: c,
            value: v,
            ts_ms: ts,
        }
    }

    #[test]
    fn raw_record_incomplete_tail_warning() {
        let dir = std::env::temp_dir().join(format!("capsula-raw-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("rec.bin");
        // One complete record + 5 stray bytes.
        let mut data = Vec::new();
        data.extend_from_slice(&10i64.to_le_bytes());
        data.extend_from_slice(&0i64.to_le_bytes());
        data.extend_from_slice(&EV_KEY.to_le_bytes());
        data.extend_from_slice(&BTN_TOUCH.to_le_bytes());
        data.extend_from_slice(&1i32.to_le_bytes());
        data.extend_from_slice(&[0xde, 0xad, 0xbe, 0xef, 0x42]);
        std::fs::write(&p, &data).unwrap();
        let events = read_raw_events(&p).unwrap();
        assert_eq!(events.len(), 1);
    }

    #[test]
    fn file_playback_produces_tap() {
        let cfg = Config::default();
        let (tx, rx) = channel();
        let dir = std::env::temp_dir().join(format!("capsula-raw2-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("tap.bin");
        let mut data = Vec::new();
        let mut push = |t: u16, c: u16, v: i32, s: i64, u: i64| {
            data.extend_from_slice(&s.to_le_bytes());
            data.extend_from_slice(&u.to_le_bytes());
            data.extend_from_slice(&t.to_le_bytes());
            data.extend_from_slice(&c.to_le_bytes());
            data.extend_from_slice(&v.to_le_bytes());
        };
        push(EV_KEY, BTN_TOUCH, 1, 1000, 0);
        push(EV_SYN, SYN_REPORT, 0, 1000, 0);
        push(EV_KEY, BTN_TOUCH, 0, 1000, 100_000);
        push(EV_SYN, SYN_REPORT, 0, 1000, 100_000);
        std::fs::write(&p, &data).unwrap();
        let n = play_file(&cfg, &p, &tx).unwrap();
        assert_eq!(n, 4);
        let mut got_tap = false;
        while let Ok(ev) = rx.try_recv() {
            if matches!(ev, TouchStreamEvent::Gesture(Gesture::Tap)) {
                got_tap = true;
            }
        }
        assert!(got_tap, "tap must be flushed by final flush");
    }

    #[test]
    fn poll_hup_is_a_device_loss() {
        assert_eq!(
            poll_loss_reason(libc::POLLHUP).as_deref(),
            Some("POLLHUP"),
            "synthetic POLLHUP must be reported, not treated as readable input"
        );
        assert_eq!(
            poll_loss_reason(libc::POLLERR | libc::POLLHUP).as_deref(),
            Some("POLLERR|POLLHUP")
        );
        assert_eq!(
            poll_loss_reason(libc::POLLNVAL).as_deref(),
            Some("POLLNVAL")
        );
        assert_eq!(poll_loss_reason(libc::POLLIN), None);
    }

    #[test]
    fn mt_sequence_via_pipeline() {
        let cfg = Config::default();
        let mut pl = TouchPipeline::new(&cfg, None);
        let out = pl.feed_batch(&[
            ev(EV_ABS, ABS_MT_TRACKING_ID, 1, 100),
            ev(EV_ABS, ABS_MT_POSITION_X, 275, 100),
            ev(EV_ABS, ABS_MT_POSITION_Y, 275, 100),
            ev(EV_SYN, SYN_REPORT, 0, 100),
        ]);
        assert!(out.is_empty(), "down alone emits nothing");
        let _ = pl.feed_batch(&[
            ev(EV_ABS, ABS_MT_TRACKING_ID, -1, 200),
            ev(EV_SYN, SYN_REPORT, 0, 200),
        ]);
        // Contact held 100ms (> noise) -> tap candidate; flush the window.
        let flushed = pl.flush_final();
        assert!(matches!(
            flushed.last(),
            Some(TouchStreamEvent::Gesture(Gesture::Tap))
        ));
    }
}
