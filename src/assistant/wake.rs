//! Local wake word detection.
//!
//! The `marusia` backend runs the factory VK Capsula wake-word model converted
//! to ONNX. Model files are supplied by the operator. Inference uses
//! `tract-onnx` on the mic keeper's continuous 16 kHz mono stream in
//! 1280-sample (80 ms) chunks.

mod marusia;

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use crate::config::Config;
use crate::error::CapResult;

use marusia::MarusiaDetector;

const CHUNK_SAMPLES: usize = 1280;

/// Bridges the mic keeper's continuous PCM stream to a daemon event.
pub struct WakeWordWatcher {
    detector: MarusiaDetector,
    on_detect: Box<dyn Fn() + Send>,
    /// False while an assistant turn owns the microphone.
    active: Arc<AtomicBool>,
    was_active: bool,
    pending: Vec<i16>,
}

impl WakeWordWatcher {
    pub fn new(
        cfg: &Config,
        on_detect: impl Fn() + Send + 'static,
        active: Arc<AtomicBool>,
    ) -> CapResult<Self> {
        Ok(Self {
            detector: MarusiaDetector::load(cfg)?,
            on_detect: Box::new(on_detect),
            active,
            was_active: true,
            pending: Vec::with_capacity(CHUNK_SAMPLES),
        })
    }

    /// Feed 16 kHz mono samples. Partial blocks are carried over so the 80 ms
    /// alignment never drifts. Errors are logged and skipped: one bad chunk
    /// must not kill the mic keeper.
    pub fn feed(&mut self, samples: &[i16]) {
        let active = self.active.load(Ordering::SeqCst);
        if !active {
            if self.was_active {
                self.detector.reset();
                self.was_active = false;
            }
            self.pending.clear();
            return;
        }
        if !self.was_active {
            self.detector.reset();
            self.was_active = true;
        }

        self.pending.extend_from_slice(samples);
        while self.pending.len() >= CHUNK_SAMPLES {
            let chunk: Vec<f32> = self
                .pending
                .drain(..CHUNK_SAMPLES)
                .map(|s| s as f32)
                .collect();
            match self.detector.detect_chunk(&chunk) {
                Ok(true) => {
                    self.detector.reset_buffers();
                    tracing::info!("wake word detected");
                    (self.on_detect)();
                }
                Ok(false) => {}
                Err(e) => tracing::warn!(error = %e, "wake word inference failed"),
            }
        }
    }
}

/// `--check` support: load the wake model without starting the mic.
pub fn probe(cfg: &Config) -> CapResult<()> {
    MarusiaDetector::load(cfg).map(|_| ())
}
