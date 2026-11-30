//! Microphone capture (local VAD) and spoken-answer playback.
//!
//! Both functions are blocking and are called through `spawn_blocking`. They
//! publish a 0..1000 RMS level so `listening.json` can be driven from real
//! signal instead of a fixed timeline.

use std::collections::VecDeque;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::time::{Duration, Instant};

use crate::audio::decode::Decoder;
use crate::audio::{PcmSpec, PulseRecord, PulseSimple};
use crate::config::{Config, load_sys_volume};
use crate::error::CapResult;

const CAPTURE_RATE: u32 = 16_000;
const CHUNK_FRAMES: usize = 320; // 20 ms at 16 kHz
const PLAY_CHUNK_FRAMES: usize = 2048;
// A knock or a cup clink lasts 20-180 ms. Speech runs are normally longer,
// so short bursts must not open the utterance or reset its trailing pause.
const START_CONFIRM_FRAMES: usize = 4; // 80 ms
const SILENCE_CONFIRM_FRAMES: usize = 3; // 60 ms

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CaptureOutcome {
    Captured(Vec<i16>),
    NoSpeech,
    Cancelled,
}

fn publish_level(level: &AtomicU32, rms: f64) {
    let scaled = (rms * 4000.0).round();
    level.store(scaled.clamp(0.0, 1000.0) as u32, Ordering::SeqCst);
}

pub fn rms(samples: &[i16]) -> f64 {
    if samples.is_empty() {
        return 0.0;
    }
    let sum: f64 = samples
        .iter()
        .map(|s| {
            let v = *s as f64 / 32768.0;
            v * v
        })
        .sum();
    (sum / samples.len() as f64).sqrt()
}

/// Drain the configured mic source for the whole daemon lifetime.
///
/// On RK3308 the first `speex` capture after boot is about 5x quieter than a
/// capture taken while another recorder is already draining the source; the
/// quiet WAV decodes to an empty Deepgram transcript. This keeper keeps the
/// ALSA/Pulse source unsuspended so a `long_press` never pays the warm-up
/// penalty. Assistant turns open their own independent record stream.
///
/// The same continuous stream feeds the optional wake word watcher. Detection
/// must see every 80 ms block: putting a VAD in front of it would break the
/// score history. No extra Pulse stream is opened for the wake word.
pub fn keep_mic_warm(
    cfg: Arc<Config>,
    source: String,
    stop: Arc<AtomicBool>,
    mut wake: Option<crate::assistant::wake::WakeWordWatcher>,
) -> CapResult<()> {
    let mut rec = PulseRecord::open(
        &cfg,
        PcmSpec {
            rate: CAPTURE_RATE,
            channels: 1,
        },
        &source,
    )?;
    let mut buf = vec![0u8; CHUNK_FRAMES * 2];
    let mut samples = Vec::with_capacity(CHUNK_FRAMES);
    tracing::info!(%source, wake_word = wake.is_some(), "assistant mic keeper started");
    while !stop.load(Ordering::SeqCst) {
        rec.read(&mut buf)?;
        if let Some(watcher) = wake.as_mut() {
            samples.clear();
            for chunk in buf.chunks_exact(2) {
                samples.push(i16::from_le_bytes([chunk[0], chunk[1]]));
            }
            watcher.feed(&samples);
        }
    }
    Ok(())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum VadResult {
    Waiting,
    Speech,
    End,
}

/// Adaptive voice detector. The closing threshold is relative to both the
/// measured room noise and the current speech level: a fixed absolute gate
/// never sees a "pause" on a noisy in-car microphone, so capture would run
/// until the hard limit instead of ending after the utterance.
#[derive(Debug, Clone)]
struct VadTracker {
    gate: f64,
    silence_limit: usize,
    noise_floor: f64,
    speech_level: f64,
    silence_frames: usize,
    open_run: usize,
    active_run: usize,
    speaking: bool,
}

impl VadTracker {
    fn new(gate: f64, silence_ms: u64) -> Self {
        Self {
            gate,
            silence_limit: ((silence_ms * CAPTURE_RATE as u64 / 1000) as usize).max(CHUNK_FRAMES),
            noise_floor: 0.0,
            speech_level: 0.0,
            silence_frames: 0,
            open_run: 0,
            active_run: 0,
            speaking: false,
        }
    }

    fn feed(&mut self, rms: f64) -> VadResult {
        if !self.speaking {
            // Slow EMA: a breath or a passing noise must not move the floor.
            self.noise_floor = self.noise_floor * 0.98 + rms * 0.02;
            let open = self.gate.max(self.noise_floor * 2.0).max(0.008);
            if rms > open {
                self.open_run += 1;
            } else {
                self.open_run = 0;
            }
            if self.open_run >= START_CONFIRM_FRAMES {
                self.speaking = true;
                self.speech_level = rms;
                self.silence_frames = 0;
                self.open_run = 0;
                return VadResult::Speech;
            }
            return VadResult::Waiting;
        }

        // Rise fast, fall slowly: a short pause inside a phrase must not drag
        // the reference down to the noise floor before the trailing pause.
        if rms > self.speech_level {
            self.speech_level = self.speech_level * 0.5 + rms * 0.5;
        } else {
            self.speech_level = self.speech_level * 0.995 + rms * 0.005;
        }
        // Re-lock on the background during a pause. Speech may start before
        // the pre-roll EMA has converged (or after a loud transient), so the
        // quiet frames themselves are the best noise reference we have.
        if rms < self.speech_level * 0.5 {
            self.noise_floor = self.noise_floor * 0.5 + rms * 0.5;
        }
        let margin = (self.speech_level - self.noise_floor).max(0.0) * 0.25;
        let close = (self.gate * 0.5)
            .max(self.noise_floor * 1.2 + margin)
            .min(self.speech_level * 0.8);
        if rms >= close {
            self.active_run += 1;
        } else {
            self.active_run = 0;
        }
        if self.active_run >= SILENCE_CONFIRM_FRAMES {
            self.silence_frames = 0;
        } else {
            self.silence_frames += CHUNK_FRAMES;
        }
        if self.silence_frames >= self.silence_limit {
            VadResult::End
        } else {
            VadResult::Speech
        }
    }
}

/// Record from the AEC/beamformed source until the caller cancels, VAD detects
/// a trailing pause after the minimum listening window since speech started,
/// or `assistant_max_record_s` is reached.
pub fn capture(cfg: &Config, level: &AtomicU32, cancel: &AtomicBool) -> CapResult<CaptureOutcome> {
    let spec = crate::audio::PcmSpec {
        rate: CAPTURE_RATE,
        channels: 1,
    };
    let mut record = PulseRecord::open(cfg, spec, &cfg.assistant_mic_source)?;
    let mut bytes = vec![0u8; CHUNK_FRAMES * 2];
    let mut pre_roll: VecDeque<i16> = VecDeque::with_capacity(CAPTURE_RATE as usize / 5);
    let mut vad = VadTracker::new(cfg.assistant_vad_threshold, cfg.assistant_silence_ms);
    let start = Instant::now();
    let limit = Duration::from_secs(cfg.assistant_max_record_s);
    // Once speech starts, keep the mic open for at least this window even if
    // the VAD would close earlier. Waiting for first speech is separately
    // bounded by speech_timeout.
    let min_listen = Duration::from_millis(cfg.assistant_min_listen_ms);
    let mut speech_started: Option<Instant> = None;
    let speech_wait = Duration::from_millis(
        cfg.assistant_speech_timeout_ms
            .max(cfg.assistant_min_listen_ms),
    );

    loop {
        if cancel.load(Ordering::SeqCst) {
            level.store(0, Ordering::SeqCst);
            return Ok(CaptureOutcome::Cancelled);
        }
        if start.elapsed() >= limit {
            tracing::warn!(
                seconds = cfg.assistant_max_record_s,
                "assistant capture limit reached"
            );
            break;
        }
        if cfg.assistant_speech_timeout_ms > 0 && !vad.speaking && start.elapsed() >= speech_wait {
            tracing::debug!(
                ms = speech_wait.as_millis() as u64,
                configured_ms = cfg.assistant_speech_timeout_ms,
                min_listen_ms = cfg.assistant_min_listen_ms,
                "assistant listening timed out waiting for speech"
            );
            break;
        }
        record.read(&mut bytes)?;

        let mut frame = Vec::with_capacity(CHUNK_FRAMES);
        for chunk in bytes.chunks_exact(2) {
            frame.push(i16::from_le_bytes([chunk[0], chunk[1]]));
        }
        let level_rms = rms(&frame);
        publish_level(level, level_rms);

        let was_speaking = vad.speaking;
        let decision = vad.feed(level_rms);
        if !was_speaking && vad.speaking {
            speech_started = Some(Instant::now());
            tracing::debug!(rms = level_rms, "assistant VAD opened");
        }
        match decision {
            VadResult::Waiting => {
                pre_roll.extend(frame);
                while pre_roll.len() > CAPTURE_RATE as usize / 5 {
                    pre_roll.pop_front();
                }
                continue;
            }
            VadResult::Speech => pre_roll.extend(frame),
            VadResult::End => {
                let min_reached = match speech_started {
                    Some(at) => at.elapsed() >= min_listen,
                    None => min_listen.is_zero(),
                };
                if min_reached {
                    tracing::debug!(rms = level_rms, "assistant VAD closed on trailing pause");
                    break;
                }
                // Keep the minimum listening window open: the user may still
                // continue the phrase, and the VAD can reopen on new speech.
                pre_roll.extend(frame);
            }
        }
    }

    level.store(0, Ordering::SeqCst);
    if cancel.load(Ordering::SeqCst) {
        return Ok(CaptureOutcome::Cancelled);
    }
    if !vad.speaking || pre_roll.is_empty() {
        return Ok(CaptureOutcome::NoSpeech);
    }
    Ok(CaptureOutcome::Captured(pre_roll.into()))
}

/// Decode and play the TTS MP3, publishing RMS for the listening animation.
pub fn play_answer(
    cfg: &Config,
    mp3: &[u8],
    level: &AtomicU32,
    cancel: &AtomicBool,
) -> CapResult<()> {
    let source = symphonia::core::io::ReadOnlySource::new(std::io::Cursor::new(mp3.to_vec()));
    let mut decoder = Decoder::open_source(Box::new(source), "assistant.mp3")?;
    let spec = decoder.spec();
    let pa = match PulseSimple::open_on_device(
        cfg,
        spec,
        "capsula-assistant-tts",
        Some(&cfg.assistant_sink),
    ) {
        Ok(pa) => pa,
        Err(e) => {
            tracing::warn!(error = %e, sink = %cfg.assistant_sink,
                "assistant sink unavailable; using default sink");
            PulseSimple::open(cfg, spec, "capsula-assistant-tts")?
        }
    };
    let gain = load_sys_volume(cfg);
    let mut frames = 0usize;
    while let Some(chunk) = decoder.next_chunk(PLAY_CHUNK_FRAMES)? {
        if cancel.load(Ordering::SeqCst) {
            break;
        }
        publish_level(level, rms(&chunk.data));
        let mut chunk = chunk;
        chunk.apply_gain(gain);
        pa.write_chunk(&chunk)?;
        frames += chunk.frames();
    }
    decoder.finalize();
    pa.drain()?;
    level.store(0, Ordering::SeqCst);
    tracing::info!(frames, "assistant answer played");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rms_of_silence_and_tone() {
        assert_eq!(rms(&[]), 0.0);
        assert_eq!(rms(&[0; 100]), 0.0);
        let tone = [i16::MAX; 100];
        assert!((rms(&tone) - 1.0).abs() < 0.001);
    }

    #[test]
    fn level_scales_and_clamps() {
        let level = AtomicU32::new(999);
        publish_level(&level, 0.25);
        assert_eq!(level.load(Ordering::SeqCst), 1000);
        publish_level(&level, 0.0);
        assert_eq!(level.load(Ordering::SeqCst), 0);
    }

    fn feed_n(vad: &mut VadTracker, rms: f64, n: usize) -> VadResult {
        let mut last = VadResult::Waiting;
        for _ in 0..n {
            last = vad.feed(rms);
        }
        last
    }

    fn open(vad: &mut VadTracker, rms: f64) -> VadResult {
        feed_n(vad, rms, START_CONFIRM_FRAMES)
    }

    #[test]
    fn vad_ends_after_trailing_pause_relative_to_speech() {
        let mut vad = VadTracker::new(0.02, 900);
        assert_eq!(feed_n(&mut vad, 0.02, 10), VadResult::Waiting);
        assert_eq!(open(&mut vad, 0.12), VadResult::Speech);
        assert_eq!(feed_n(&mut vad, 0.12, 30), VadResult::Speech);
        // 900 ms of noise at 0.02 must close even though it is above the old
        // fixed 0.8 * gate (0.016) floor.
        assert_eq!(feed_n(&mut vad, 0.02, 44), VadResult::Speech);
        assert_eq!(vad.feed(0.02), VadResult::End);
    }

    #[test]
    fn vad_ignores_steady_background_noise() {
        let mut vad = VadTracker::new(0.02, 900);
        assert_eq!(feed_n(&mut vad, 0.02, 200), VadResult::Waiting);
        assert!(!vad.speaking);
    }

    #[test]
    fn vad_accepts_quiet_speech_above_the_noise_floor() {
        let mut vad = VadTracker::new(0.02, 900);
        assert_eq!(feed_n(&mut vad, 0.01, 10), VadResult::Waiting);
        assert_eq!(open(&mut vad, 0.03), VadResult::Speech);
        assert_eq!(feed_n(&mut vad, 0.03, 20), VadResult::Speech);
        assert_eq!(feed_n(&mut vad, 0.01, 45), VadResult::End);
    }

    #[test]
    fn vad_does_not_end_on_a_short_pause_inside_a_phrase() {
        let mut vad = VadTracker::new(0.02, 900);
        assert_eq!(open(&mut vad, 0.10), VadResult::Speech);
        assert_eq!(feed_n(&mut vad, 0.10, 10), VadResult::Speech);
        assert_eq!(feed_n(&mut vad, 0.02, 10), VadResult::Speech);
        assert_eq!(feed_n(&mut vad, 0.10, 10), VadResult::Speech);
        assert_eq!(feed_n(&mut vad, 0.02, 45), VadResult::End);
    }

    #[test]
    fn vad_ignores_short_impulse_before_speech() {
        let mut vad = VadTracker::new(0.02, 900);
        assert_eq!(feed_n(&mut vad, 0.4, 2), VadResult::Waiting);
        assert_eq!(feed_n(&mut vad, 0.0, 10), VadResult::Waiting);
        assert!(!vad.speaking);
    }

    #[test]
    fn vad_short_impulse_does_not_reset_trailing_pause() {
        let mut vad = VadTracker::new(0.02, 900);
        assert_eq!(open(&mut vad, 0.12), VadResult::Speech);
        assert_eq!(feed_n(&mut vad, 0.12, 10), VadResult::Speech);
        assert_eq!(feed_n(&mut vad, 0.02, 10), VadResult::Speech);
        // Two loud frames are shorter than SILENCE_CONFIRM_FRAMES, so the
        // trailing-pause counter keeps growing through the knock.
        assert_eq!(feed_n(&mut vad, 0.4, 2), VadResult::Speech);
        assert_eq!(feed_n(&mut vad, 0.02, 32), VadResult::Speech);
        assert_eq!(vad.feed(0.02), VadResult::End);
    }
}
