//! Wake word detection in the openWakeWord format.
//!
//! Three ONNX files are loaded at startup from the configured directory:
//! `melspectrogram.onnx`, `embedding_model.onnx`, and the classifier named by
//! `assistant_wakeword_model`. All three ONNX files are placed there by the
//! operator. None is bundled or downloaded by this project.
//!
//! The feature pipeline mirrors openWakeWord's streaming frontend: 16 kHz mono
//! samples are consumed in 1280-sample (80 ms) chunks, the mel windows keep a
//! 480-sample lookback across chunk boundaries, and the last 16 embeddings are
//! scored by the classifier. A trigger is the falling edge of a score run whose
//! average stays above the configured threshold, with a cooldown.
//!
//! Inference uses `tract-onnx` directly: no `cpal`, no ALSA dependency from the
//! detector and no native ONNX Runtime. The daemon's mic keeper supplies the
//! continuous audio stream. A cheap RMS prefilter skips the expensive embedding
//! model on quiet chunks. The mel frontend and classifier still run on every
//! chunk, so the first sounds and the falling edge are preserved.

use std::collections::VecDeque;
use std::fmt::Display;
use std::io::Cursor;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use tract_onnx::prelude::*;

use crate::config::Config;
use crate::error::{CapError, CapResult};

const MEL_LOOKBACK: usize = 160 * 3;
const CHUNK_SAMPLES: usize = 1280;
const MEL_INPUT_SAMPLES: usize = MEL_LOOKBACK + CHUNK_SAMPLES;
const MELS_PER_CHUNK: usize = MEL_INPUT_SAMPLES / 160 - 3;
const MEL_HISTORY: usize = 80 / MELS_PER_CHUNK;
const MEL_WINDOW: usize = 76;
const MEL_WINDOW_START: usize = MEL_HISTORY * MELS_PER_CHUNK - MEL_WINDOW;
const MEL_BINS: usize = 32;
const EMBEDDING_DIMS: usize = 96;
const FEATURE_FRAMES: usize = 16;
const SCORE_WINDOW: usize = 12;
const FALLING_EDGE_SCORE: f32 = 0.1;
const SILENCE_SAMPLES: usize = 16_000 * 10;
const BASELINE_MEL_FRAMES: usize = SILENCE_SAMPLES / 160 - 3;

fn inference_error(e: impl Display) -> CapError {
    CapError::Other(format!("wake word inference: {e}"))
}

fn load_model(path: &Path, input_fact: Option<&[usize]>) -> CapResult<Arc<TypedRunnableModel>> {
    let bytes = std::fs::read(path)
        .map_err(|e| CapError::Config(format!("wake word model '{}': {e}", path.display())))?;
    let mut model = tract_onnx::onnx()
        .model_for_read(&mut Cursor::new(bytes))
        .map_err(inference_error)?;
    if let Some(shape) = input_fact {
        model = model
            .with_input_fact(0, f32::fact(shape).into())
            .map_err(inference_error)?;
    }
    model
        .into_optimized()
        .map_err(inference_error)?
        .into_runnable()
        .map_err(inference_error)
}

/// openWakeWord starts its mel history with ones, not zeros.
fn initial_mel() -> Tensor {
    Tensor::from_shape(
        &[MELS_PER_CHUNK, MEL_BINS],
        &vec![1.0f32; MELS_PER_CHUNK * MEL_BINS],
    )
    .expect("constant mel shape")
}

fn mel_chunk(
    model: &Arc<TypedRunnableModel>,
    lookback: &mut [f32],
    samples: &[f32],
) -> CapResult<Tensor> {
    let mut input = Vec::with_capacity(MEL_INPUT_SAMPLES);
    input.extend_from_slice(lookback);
    input.extend_from_slice(samples);
    lookback.copy_from_slice(&samples[CHUNK_SAMPLES - MEL_LOOKBACK..]);

    let input = Tensor::from_shape(&[1, MEL_INPUT_SAMPLES], &input).map_err(inference_error)?;
    let output = model.run(tvec!(input.into())).map_err(inference_error)?;
    let mel = output[0]
        .clone()
        .into_tensor()
        .into_shape(&[MELS_PER_CHUNK, MEL_BINS])
        .map_err(inference_error)?
        .into_plain_array::<f32>()
        .map_err(inference_error)?
        .mapv(|v| v / 10.0 + 2.0)
        .into_tensor();
    Ok(mel)
}

fn embedding(model: &Arc<TypedRunnableModel>, mel_history: &VecDeque<Tensor>) -> CapResult<Tensor> {
    let stacked = Tensor::stack_tensors(0, &mel_history.iter().cloned().collect::<Vec<_>>())
        .map_err(inference_error)?;
    let window = stacked
        .slice(0, MEL_WINDOW_START, MEL_HISTORY * MELS_PER_CHUNK)
        .map_err(inference_error)?
        .into_shape(&[1, MEL_WINDOW, MEL_BINS, 1])
        .map_err(inference_error)?;
    let output = model.run(tvec!(window.into())).map_err(inference_error)?;
    output[0]
        .clone()
        .into_tensor()
        .into_shape(&[1, 1, 1, EMBEDDING_DIMS])
        .map_err(inference_error)
}

/// openWakeWord fills the feature history with embeddings from 10 seconds of
/// silence. Some classifiers are very sensitive to this baseline and score
/// noise as the wake word when it is missing.
fn silence_embedding(
    mel_model: &Arc<TypedRunnableModel>,
    embedding_model: &Arc<TypedRunnableModel>,
) -> CapResult<Tensor> {
    let silence = Tensor::from_shape(&[1, SILENCE_SAMPLES], &vec![0.0f32; SILENCE_SAMPLES])
        .map_err(inference_error)?;
    let output = mel_model
        .run(tvec!(silence.into()))
        .map_err(inference_error)?;
    let mel = output[0]
        .clone()
        .into_tensor()
        .into_shape(&[BASELINE_MEL_FRAMES, MEL_BINS])
        .map_err(inference_error)?
        .into_plain_array::<f32>()
        .map_err(inference_error)?
        .mapv(|v| v / 10.0 + 2.0)
        .into_tensor();
    let window = mel
        .slice(0, 0, MEL_WINDOW)
        .map_err(inference_error)?
        .into_shape(&[1, MEL_WINDOW, MEL_BINS, 1])
        .map_err(inference_error)?;
    let baseline = embedding_model
        .run(tvec!(window.into()))
        .map_err(inference_error)?;
    baseline[0]
        .clone()
        .into_tensor()
        .into_shape(&[1, 1, 1, EMBEDDING_DIMS])
        .map_err(inference_error)
}

/// Average of the scores above `threshold`. A run of `min_hits` positive
/// frames is required so single-frame noise cannot trigger the assistant.
fn positive_average(scores: &VecDeque<f32>, threshold: f32, min_hits: usize) -> f32 {
    let (sum, count) = scores.iter().fold((0.0f32, 0usize), |(sum, count), score| {
        if *score > threshold {
            (sum + *score, count + 1)
        } else {
            (sum, count)
        }
    });
    if count >= min_hits {
        sum / count as f32
    } else {
        0.0
    }
}

struct WakeDetector {
    mel: Arc<TypedRunnableModel>,
    embedding: Arc<TypedRunnableModel>,
    classifier: Arc<TypedRunnableModel>,
    mel_lookback: Vec<f32>,
    mel_history: VecDeque<Tensor>,
    baseline_embedding: Tensor,
    features: VecDeque<Tensor>,
    scores: VecDeque<f32>,
    threshold: f32,
    min_hits: usize,
    vad_rms: f32,
    cooldown: Duration,
    last_detection: Instant,
}

impl WakeDetector {
    fn load(cfg: &Config) -> CapResult<Self> {
        let dir = cfg.assistant_wakeword_dir();
        let mel = load_model(
            &dir.join("melspectrogram.onnx"),
            Some(&[1, MEL_INPUT_SAMPLES]),
        )?;
        let embedding = load_model(
            &dir.join("embedding_model.onnx"),
            Some(&[1, MEL_WINDOW, MEL_BINS, 1]),
        )?;
        let classifier = load_model(&dir.join(&cfg.assistant_wakeword_model), None)?;
        let baseline_mel = load_model(
            &dir.join("melspectrogram.onnx"),
            Some(&[1, SILENCE_SAMPLES]),
        )?;
        let baseline_embedding = silence_embedding(&baseline_mel, &embedding)?;
        let cooldown = Duration::from_millis(cfg.assistant_wakeword_cooldown_ms);
        let ready_at = Instant::now()
            .checked_sub(cooldown)
            .unwrap_or_else(Instant::now);
        let mut detector = Self {
            mel,
            embedding,
            classifier,
            mel_lookback: vec![0.0; MEL_LOOKBACK],
            mel_history: VecDeque::with_capacity(MEL_HISTORY),
            baseline_embedding: baseline_embedding.clone(),
            features: VecDeque::with_capacity(FEATURE_FRAMES),
            scores: VecDeque::with_capacity(SCORE_WINDOW),
            threshold: cfg.assistant_wakeword_threshold,
            min_hits: cfg.assistant_wakeword_min_hits as usize,
            vad_rms: cfg.assistant_wakeword_vad_rms,
            cooldown,
            last_detection: ready_at,
        };
        detector.reset_buffers();
        Ok(detector)
    }

    /// Drop score history and frontend state without changing the cooldown.
    fn reset_buffers(&mut self) {
        self.mel_lookback.fill(0.0);
        self.mel_history.clear();
        self.features.clear();
        self.scores.clear();
        for _ in 0..MEL_HISTORY {
            self.mel_history.push_back(initial_mel());
        }
        for _ in 0..FEATURE_FRAMES {
            self.features.push_back(self.baseline_embedding.clone());
        }
    }

    /// Full reset, used when detection resumes after an assistant turn.
    /// Start a fresh cooldown so TTS tail audio cannot immediately retrigger.
    fn reset(&mut self) {
        self.reset_buffers();
        self.last_detection = Instant::now();
    }

    fn detect_chunk(&mut self, samples: &[f32]) -> CapResult<bool> {
        if samples.len() != CHUNK_SAMPLES {
            return Ok(false);
        }

        let rms = (samples.iter().map(|s| *s * *s).sum::<f32>() / samples.len() as f32).sqrt();
        let quiet = self.vad_rms > 0.0 && rms < self.vad_rms;

        // The mel model is cheap and keeps the cross-chunk lookback aligned,
        // so it always runs. The embedding model dominates the CPU cost; on
        // quiet chunks the silence baseline is reused instead. The classifier
        // still scores every chunk so a falling edge after speech is not lost.
        let mel_chunk = mel_chunk(&self.mel, &mut self.mel_lookback, samples)?;
        self.mel_history.push_back(mel_chunk);
        self.mel_history.pop_front();
        if quiet {
            self.features.push_back(self.baseline_embedding.clone());
            self.features.pop_front();
        } else {
            let new_embedding = embedding(&self.embedding, &self.mel_history)?;
            self.features.push_back(new_embedding);
            self.features.pop_front();
        }

        let stacked = Tensor::stack_tensors(0, &self.features.iter().cloned().collect::<Vec<_>>())
            .map_err(inference_error)?;
        let features = stacked
            .into_shape(&[1, FEATURE_FRAMES, EMBEDDING_DIMS])
            .map_err(inference_error)?;
        let classifier_out = self
            .classifier
            .run(tvec!(features.into()))
            .map_err(inference_error)?;
        let probability = classifier_out[0]
            .clone()
            .into_tensor()
            .cast_to::<f32>()
            .map_err(inference_error)?
            .into_owned()
            .into_plain_array::<f32>()
            .map_err(inference_error)?
            .as_slice()
            .and_then(|s| s.first())
            .copied()
            .unwrap_or(0.0);

        self.scores.push_back(probability);
        if self.scores.len() > SCORE_WINDOW {
            self.scores.pop_front();
        }
        let average = positive_average(&self.scores, self.threshold, self.min_hits);
        if average > 0.1 {
            tracing::debug!(probability, average, "wake word score");
        }
        let detected = probability < FALLING_EDGE_SCORE
            && average > self.threshold
            && self.last_detection.elapsed() >= self.cooldown;
        if detected {
            self.last_detection = Instant::now();
        }
        Ok(detected)
    }
}

/// Bridges the mic keeper's continuous PCM stream to a daemon event.
pub struct WakeWordWatcher {
    detector: WakeDetector,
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
            detector: WakeDetector::load(cfg)?,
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
                // openWakeWord's frontend feeds raw int16 magnitudes as f32
                // (no 0..1 normalisation) to the mel model.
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

/// `--check` support: load the three model files without starting the mic.
pub fn probe(cfg: &Config) -> CapResult<()> {
    WakeDetector::load(cfg).map(|_| ())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn positive_average_needs_a_run_of_scores() {
        let scores = VecDeque::from(vec![0.9, 0.9, 0.9]);
        assert_eq!(positive_average(&scores, 0.3, 4), 0.0);
        assert!((positive_average(&scores, 0.3, 3) - 0.9).abs() < 0.001);
        let scores = VecDeque::from(vec![0.9, 0.9, 0.9, 0.5]);
        let avg = positive_average(&scores, 0.3, 4);
        assert!((avg - 0.8).abs() < 0.001);
        // Scores below the threshold must not dilute the average.
        let scores = VecDeque::from(vec![0.9, 0.05, 0.9, 0.9, 0.9]);
        let avg = positive_average(&scores, 0.3, 4);
        assert!((avg - 0.9).abs() < 0.001);
    }

    #[test]
    fn constants_match_openwakeword_streaming_layout() {
        assert_eq!(CHUNK_SAMPLES, 1280);
        assert_eq!(MEL_INPUT_SAMPLES, 1760);
        assert_eq!(MELS_PER_CHUNK, 8);
        assert_eq!(MEL_HISTORY, 10);
        assert_eq!(MEL_HISTORY * MELS_PER_CHUNK, 80);
        assert_eq!(MEL_WINDOW_START, 4);
    }
}
