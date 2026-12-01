//! Factory VK Capsula wake-word model backend.
//!
//! The model is a stateful TFLite graph from the speaker firmware. It is not
//! bundled here. The operator converts their own copy with the public
//! conversion scripts and supplies `kws.onnx` plus `kws_state.npz` in the
//! wake-word directory.
//!
//! This module mirrors the recovered frontend and scoring rule:
//! 1280 int16 samples per call, 8 overlapping 25 ms frames, 40 log-mel bands,
//! two probability heads, and 17 recurrent states carried between calls.

use std::fmt::Display;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use tract_onnx::prelude::*;

use crate::config::Config;
use crate::error::{CapError, CapResult};

const CHUNK_SAMPLES: usize = 1280;
const WINDOW: usize = 400;
const HOP: usize = 160;
const NFFT: usize = 512;
const MEL_BINS: usize = 40;
const FRAMES: usize = 8;
const CARRY: usize = WINDOW - HOP;
const STATE_COUNT: usize = 17;
const SAMPLE_RATE: f64 = 16_000.0;

fn inference_error(e: impl Display) -> CapError {
    CapError::Other(format!("marusia wake word inference: {e}"))
}

fn config_error(e: impl Display) -> CapError {
    CapError::Config(format!("marusia wake word: {e}"))
}

fn read_u16(bytes: &[u8], offset: usize, what: &str) -> CapResult<u16> {
    let raw = bytes
        .get(offset..offset + 2)
        .ok_or_else(|| config_error(format!("truncated {what}")))?;
    Ok(u16::from_le_bytes([raw[0], raw[1]]))
}

fn read_u32(bytes: &[u8], offset: usize, what: &str) -> CapResult<u32> {
    let raw = bytes
        .get(offset..offset + 4)
        .ok_or_else(|| config_error(format!("truncated {what}")))?;
    Ok(u32::from_le_bytes([raw[0], raw[1], raw[2], raw[3]]))
}

fn find_bytes(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || haystack.len() < needle.len() {
        return None;
    }
    haystack
        .windows(needle.len())
        .position(|window| window == needle)
}

fn parse_shape(header: &[u8]) -> CapResult<Vec<usize>> {
    let start = find_bytes(header, b"'shape': (")
        .ok_or_else(|| config_error("NPY header has no shape"))?
        + "'shape': (".len();
    let rest = &header[start..];
    let end = rest
        .iter()
        .position(|b| *b == b')')
        .ok_or_else(|| config_error("NPY header has an unterminated shape"))?;
    let text = std::str::from_utf8(&rest[..end]).map_err(config_error)?;
    let mut shape = Vec::new();
    for part in text.split(',') {
        let part = part.trim();
        if part.is_empty() {
            continue;
        }
        shape.push(
            part.parse::<usize>()
                .map_err(|_| config_error(format!("invalid NPY shape value '{part}'")))?,
        );
    }
    if shape.is_empty() {
        return Err(config_error("NPY shape is empty"));
    }
    Ok(shape)
}

fn parse_npy(data: &[u8], name: &str) -> CapResult<(Vec<usize>, Tensor)> {
    if data.len() < 10 || &data[..6] != b"\x93NUMPY" {
        return Err(config_error(format!("{name}: not a NPY file")));
    }
    if data[6] != 1 || data[7] != 0 {
        return Err(config_error(format!(
            "{name}: only NPY version 1.0 is supported"
        )));
    }
    let header_len = read_u16(data, 8, "NPY header length")? as usize;
    let header_start = 10;
    let payload_start = header_start + header_len;
    let header = data
        .get(header_start..payload_start)
        .ok_or_else(|| config_error(format!("{name}: truncated NPY header")))?;

    let descr_start = find_bytes(header, b"'descr':")
        .ok_or_else(|| config_error(format!("{name}: NPY header has no dtype")))?
        + "'descr':".len();
    let descr_rest = &header[descr_start..];
    let quote = descr_rest
        .iter()
        .position(|b| *b == b'\'')
        .ok_or_else(|| config_error(format!("{name}: invalid NPY dtype")))?;
    let descr_end = descr_rest[quote + 1..]
        .iter()
        .position(|b| *b == b'\'')
        .ok_or_else(|| config_error(format!("{name}: invalid NPY dtype")))?
        + quote
        + 1;
    let descr = std::str::from_utf8(&descr_rest[quote + 1..descr_end]).map_err(config_error)?;
    if !matches!(descr, "<f4" | "=f4" | "f4") {
        return Err(config_error(format!(
            "{name}: expected float32 state, got '{descr}'"
        )));
    }

    let fortran = find_bytes(header, b"'fortran_order':")
        .ok_or_else(|| config_error(format!("{name}: NPY header has no fortran_order")))?
        + "'fortran_order':".len();
    let fortran_value = header[fortran..]
        .iter()
        .skip_while(|b| b.is_ascii_whitespace())
        .take_while(|b| **b != b',' && **b != b'}')
        .copied()
        .collect::<Vec<u8>>();
    if fortran_value != b"False" {
        return Err(config_error(format!("{name}: fortran_order must be False")));
    }

    let shape = parse_shape(header)?;
    let expected = shape.iter().product::<usize>() * 4;
    let payload = data
        .get(payload_start..payload_start + expected)
        .ok_or_else(|| config_error(format!("{name}: truncated NPY payload")))?;
    let mut values = Vec::with_capacity(shape.iter().product());
    for chunk in payload.as_chunks::<4>().0 {
        values.push(f32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]));
    }
    let tensor = Tensor::from_shape(&shape, &values).map_err(config_error)?;
    Ok((shape, tensor))
}

fn state_index(name: &str) -> CapResult<usize> {
    let suffix = name
        .strip_prefix("st_")
        .ok_or_else(|| config_error(format!("unexpected state tensor '{name}'")))?;
    suffix
        .parse::<usize>()
        .map_err(|_| config_error(format!("unexpected state tensor '{name}'")))
}

/// Read the uncompressed ZIP produced by `numpy.savez`.
///
/// `np.savez_compressed` is deliberately unsupported: decompression would add
/// a dependency for a file that is only a few hundred kilobytes.
fn load_state_npz(path: &Path) -> CapResult<Vec<Tensor>> {
    let bytes = std::fs::read(path)
        .map_err(|e| config_error(format!("state file '{}': {e}", path.display())))?;
    if bytes.len() < 22 {
        return Err(config_error("state file is too short to be a ZIP"));
    }
    let search_start = bytes.len() - 22;
    let min_start = search_start.saturating_sub(u16::MAX as usize);
    let eocd = (min_start..=search_start)
        .rev()
        .find(|&i| &bytes[i..i + 4] == b"PK\x05\x06")
        .ok_or_else(|| config_error("state file has no ZIP end record"))?;
    let entries = read_u16(&bytes, eocd + 10, "ZIP entry count")? as usize;
    let directory_offset = read_u32(&bytes, eocd + 16, "ZIP directory offset")? as usize;

    let mut states: Vec<(usize, Tensor)> = Vec::new();
    let mut position = directory_offset;
    for _ in 0..entries {
        let header = bytes
            .get(position..position + 46)
            .ok_or_else(|| config_error("truncated ZIP directory"))?;
        if &header[..4] != b"PK\x01\x02" {
            return Err(config_error("invalid ZIP directory entry"));
        }
        let method = read_u16(&bytes, position + 10, "ZIP compression method")?;
        let compressed_size = read_u32(&bytes, position + 20, "ZIP compressed size")? as usize;
        let file_size = read_u32(&bytes, position + 24, "ZIP file size")? as usize;
        let name_len = read_u16(&bytes, position + 28, "ZIP name length")? as usize;
        let extra_len = read_u16(&bytes, position + 30, "ZIP extra length")? as usize;
        let comment_len = read_u16(&bytes, position + 32, "ZIP comment length")? as usize;
        let local_offset = read_u32(&bytes, position + 42, "ZIP local header offset")? as usize;
        let name_start = position + 46;
        let name_end = name_start + name_len;
        let raw_name = bytes
            .get(name_start..name_end)
            .ok_or_else(|| config_error("truncated ZIP entry name"))?;
        let filename = std::str::from_utf8(raw_name).map_err(config_error)?;
        let state_name = filename
            .strip_suffix(".npy")
            .ok_or_else(|| config_error(format!("state entry '{filename}' is not .npy")))?;

        if method != 0 {
            return Err(config_error(format!(
                "state entry '{filename}' is compressed; use numpy.savez, not savez_compressed"
            )));
        }
        let local = bytes
            .get(local_offset..local_offset + 30)
            .ok_or_else(|| config_error("truncated ZIP local header"))?;
        if &local[..4] != b"PK\x03\x04" {
            return Err(config_error("invalid ZIP local header"));
        }
        let local_name_len = read_u16(&bytes, local_offset + 26, "ZIP local name length")? as usize;
        let local_extra_len =
            read_u16(&bytes, local_offset + 28, "ZIP local extra length")? as usize;
        let payload_start = local_offset + 30 + local_name_len + local_extra_len;
        let payload = bytes
            .get(payload_start..payload_start + file_size)
            .ok_or_else(|| config_error(format!("truncated state entry '{filename}'")))?;
        if compressed_size != file_size {
            return Err(config_error(format!(
                "state entry '{filename}' has unexpected compression layout"
            )));
        }
        let (shape, tensor) = parse_npy(payload, filename)?;
        let expected = tensor.shape();
        if shape.len() != expected.len() {
            return Err(config_error(format!(
                "state '{filename}' has an invalid shape"
            )));
        }
        states.push((state_index(state_name)?, tensor));
        position = name_end + extra_len + comment_len;
    }

    states.sort_by_key(|(index, _)| *index);
    let indexes: Vec<usize> = states.iter().map(|(index, _)| *index).collect();
    let expected: Vec<usize> = (0..STATE_COUNT).collect();
    if indexes != expected {
        return Err(config_error(format!(
            "expected state tensors st_0..st_{}, got {:?}",
            STATE_COUNT - 1,
            indexes
        )));
    }
    Ok(states.into_iter().map(|(_, tensor)| tensor).collect())
}

fn hann_window() -> [f32; WINDOW] {
    let mut window = [0.0f32; WINDOW];
    for (i, value) in window.iter_mut().enumerate() {
        let sample =
            0.5 - 0.5 * (2.0 * std::f64::consts::PI * i as f64 / (WINDOW - 1) as f64).cos();
        *value = sample as f32;
    }
    window
}

fn hz_to_mel(hz: f64) -> f64 {
    2595.0 * (1.0 + hz / 700.0).log10()
}

fn mel_to_hz(mel: f64) -> f64 {
    700.0 * (10.0_f64.powf(mel / 2595.0) - 1.0)
}

fn mel_points() -> Vec<f64> {
    (0..=MEL_BINS + 1)
        .map(|i| {
            let mel = hz_to_mel(20.0)
                + (hz_to_mel(8000.0) - hz_to_mel(20.0)) * i as f64 / (MEL_BINS + 1) as f64;
            mel_to_hz(mel)
        })
        .collect()
}

fn mel_filters() -> Vec<Vec<f32>> {
    let points = mel_points();
    let mut filters = vec![vec![0.0f32; NFFT / 2 + 1]; MEL_BINS];
    for k in 0..=NFFT / 2 {
        let hz = k as f64 * SAMPLE_RATE / NFFT as f64;
        for (i, filter) in filters.iter_mut().enumerate() {
            let lo = points[i];
            let center = points[i + 1];
            let hi = points[i + 2];
            let rising = (hz - lo) / (center - lo);
            let falling = (hi - hz) / (hi - center);
            filter[k] = rising.max(0.0).min(falling.max(0.0)) as f32;
        }
    }
    filters
}

fn fft512(re: &mut [f64; NFFT], im: &mut [f64; NFFT]) {
    let mut j = 0usize;
    for i in 1..NFFT {
        let mut bit = NFFT >> 1;
        while j & bit != 0 {
            j ^= bit;
            bit >>= 1;
        }
        j ^= bit;
        if i < j {
            re.swap(i, j);
            im.swap(i, j);
        }
    }

    let mut len = 2usize;
    while len <= NFFT {
        let angle = -2.0 * std::f64::consts::PI / len as f64;
        let step_re = angle.cos();
        let step_im = angle.sin();
        let half = len / 2;
        for start in (0..NFFT).step_by(len) {
            let mut twiddle_re = 1.0f64;
            let mut twiddle_im = 0.0f64;
            for offset in 0..half {
                let a = start + offset;
                let b = a + half;
                let value_re = re[b] * twiddle_re - im[b] * twiddle_im;
                let value_im = re[b] * twiddle_im + im[b] * twiddle_re;
                re[b] = re[a] - value_re;
                im[b] = im[a] - value_im;
                re[a] += value_re;
                im[a] += value_im;
                let next_re = twiddle_re * step_re - twiddle_im * step_im;
                twiddle_im = twiddle_re * step_im + twiddle_im * step_re;
                twiddle_re = next_re;
            }
        }
        len *= 2;
    }
}

fn load_model(path: &Path) -> CapResult<Arc<TypedRunnableModel>> {
    let bytes = std::fs::read(path)
        .map_err(|e| config_error(format!("model '{}': {e}", path.display())))?;
    let model = tract_onnx::onnx()
        .model_for_read(&mut std::io::Cursor::new(bytes))
        .map_err(inference_error)?;
    model
        .into_optimized()
        .map_err(inference_error)?
        .into_runnable()
        .map_err(inference_error)
}

fn tensor_f32(value: &TValue) -> CapResult<Tensor> {
    Ok(value
        .clone()
        .into_tensor()
        .cast_to::<f32>()
        .map_err(inference_error)?
        .into_owned())
}

fn head_probabilities(value: &TValue) -> CapResult<Vec<f32>> {
    let values = tensor_f32(value)?
        .into_plain_array::<f32>()
        .map_err(inference_error)?;
    Ok(values.as_slice().unwrap_or(&[]).to_vec())
}

fn chunk_rms(samples: &[f32]) -> f32 {
    (samples.iter().map(|s| *s * *s).sum::<f32>() / samples.len() as f32).sqrt()
}

pub(super) struct MarusiaDetector {
    model: Arc<TypedRunnableModel>,
    initial_states: Vec<Tensor>,
    states: Vec<Tensor>,
    window: [f32; WINDOW],
    mel: Vec<Vec<f32>>,
    carry: Vec<f32>,
    threshold: f32,
    min_hits: usize,
    vad_rms: f32,
    cooldown: Duration,
    last_detection: Instant,
    hits: usize,
    last_score: f32,
}

impl MarusiaDetector {
    pub(super) fn load(cfg: &Config) -> CapResult<Self> {
        let dir = cfg.assistant_wakeword_dir();
        let state_name = if cfg.assistant_wakeword_state.trim().is_empty() {
            "kws_state.npz"
        } else {
            cfg.assistant_wakeword_state.trim()
        };
        Self::load_from_paths(
            &dir.join(&cfg.assistant_wakeword_model),
            &dir.join(state_name),
            cfg.assistant_wakeword_threshold,
            cfg.assistant_wakeword_min_hits as usize,
            cfg.assistant_wakeword_vad_rms,
            Duration::from_millis(cfg.assistant_wakeword_cooldown_ms),
        )
    }

    pub(super) fn load_from_paths(
        model_path: &Path,
        state_path: &Path,
        threshold: f32,
        min_hits: usize,
        vad_rms: f32,
        cooldown: Duration,
    ) -> CapResult<Self> {
        let model = load_model(model_path)?;
        let initial_states = load_state_npz(state_path)?;
        if initial_states.len() != STATE_COUNT {
            return Err(config_error(format!(
                "expected {STATE_COUNT} state tensors, got {}",
                initial_states.len()
            )));
        }
        let ready_at = Instant::now()
            .checked_sub(cooldown)
            .unwrap_or_else(Instant::now);
        let mut detector = Self {
            model,
            states: initial_states.clone(),
            initial_states,
            window: hann_window(),
            mel: mel_filters(),
            carry: vec![0.0; CARRY],
            threshold,
            min_hits: min_hits.max(1),
            vad_rms: vad_rms.max(0.0),
            cooldown,
            last_detection: ready_at,
            hits: 0,
            last_score: 0.0,
        };
        detector.reset_buffers();
        Ok(detector)
    }

    pub(super) fn reset_buffers(&mut self) {
        self.carry.fill(0.0);
        self.hits = 0;
        self.last_score = 0.0;
        for (state, initial) in self.states.iter_mut().zip(&self.initial_states) {
            *state = initial.clone();
        }
    }

    pub(super) fn reset(&mut self) {
        self.reset_buffers();
        self.last_detection = Instant::now();
    }

    pub(super) fn detect_chunk(&mut self, samples: &[f32]) -> CapResult<bool> {
        if samples.len() != CHUNK_SAMPLES {
            return Ok(false);
        }

        // Quiet chunks carry no wake word. Reset to the initial silence state
        // instead of running the model on room noise: this both saves CPU and
        // stops noise from accumulating into a false trigger. A normal spoken
        // "Маруся" stays well above this RMS gate.
        if self.vad_rms > 0.0 && chunk_rms(samples) < self.vad_rms {
            self.reset_buffers();
            return Ok(false);
        }

        let features = self.log_mel(samples);
        let input =
            Tensor::from_shape(&[1, FRAMES, MEL_BINS], &features).map_err(inference_error)?;
        let mut inputs = tvec!(input.into());
        for state in &self.states {
            inputs.push(state.clone().into());
        }
        let outputs = self.model.run(inputs).map_err(inference_error)?;
        if outputs.len() < 3 + STATE_COUNT {
            return Err(inference_error(format!(
                "expected at least {} outputs, got {}",
                3 + STATE_COUNT,
                outputs.len()
            )));
        }

        // Factory firmware versions differ in head order: some put a one-channel
        // logistic head first, others put the two-channel heads first. The wake
        // score needs the two softmax heads, so pick them by width instead of
        // relying on their position.
        let mut heads = Vec::with_capacity(2);
        for output in outputs.iter().take(3) {
            let values = head_probabilities(output)?;
            if values.len() == FRAMES * 2 {
                heads.push(values);
            }
        }
        if heads.len() < 2 {
            let shapes: Vec<_> = outputs
                .iter()
                .take(3)
                .map(|output| output.shape().to_vec())
                .collect();
            return Err(inference_error(format!(
                "expected two [1,{FRAMES},2] probability heads, got shapes {shapes:?}"
            )));
        }
        let score = (0..FRAMES)
            .map(|i| heads[0][i * 2 + 1].min(heads[1][i * 2 + 1]))
            .fold(0.0f32, f32::max);

        let state_start = outputs.len() - STATE_COUNT;
        for (state, output) in self.states.iter_mut().zip(outputs.iter().skip(state_start)) {
            *state = tensor_f32(output)?;
        }
        self.last_score = score;

        if score >= self.threshold {
            self.hits += 1;
        } else {
            self.hits = 0;
        }
        if score > 0.5 {
            tracing::debug!(score, hits = self.hits, "marusia wake word score");
        }
        let detected = self.hits >= self.min_hits && self.last_detection.elapsed() >= self.cooldown;
        if detected {
            self.last_detection = Instant::now();
        }
        Ok(detected)
    }

    fn log_mel(&mut self, samples: &[f32]) -> Vec<f32> {
        let mut signal = Vec::with_capacity(CARRY + CHUNK_SAMPLES);
        signal.extend_from_slice(&self.carry);
        signal.extend_from_slice(samples);
        self.carry.copy_from_slice(&signal[signal.len() - CARRY..]);

        let mut features = Vec::with_capacity(FRAMES * MEL_BINS);
        for frame in 0..FRAMES {
            let start = frame * HOP;
            let mut re = [0.0f64; NFFT];
            let mut im = [0.0f64; NFFT];
            for i in 0..WINDOW {
                re[i] = signal[start + i] as f64 * self.window[i] as f64;
            }
            fft512(&mut re, &mut im);
            let mut power = [0.0f64; NFFT / 2 + 1];
            for (bin, value) in power.iter_mut().enumerate() {
                *value = re[bin] * re[bin] + im[bin] * im[bin];
            }
            for filter in &self.mel {
                let energy = power
                    .iter()
                    .zip(filter.iter())
                    .fold(0.0f64, |sum, (p, f)| sum + *p * *f as f64);
                features.push((10.0 * (energy + 1e-3).log10()) as f32);
            }
        }
        features
    }

    #[cfg(test)]
    pub(super) fn last_score(&self) -> f32 {
        self.last_score
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hann_window_matches_numpy_symmetry() {
        let window = hann_window();
        assert_eq!(window[0], 0.0);
        assert!((window[WINDOW / 2] - 1.0).abs() < 0.0001);
        assert!((window[0] - window[WINDOW - 1]).abs() < 0.0001);
    }

    #[test]
    fn fft512_handles_dc_and_nyquist() {
        let mut re = [0.0f64; NFFT];
        let mut im = [0.0f64; NFFT];
        re.fill(1.0);
        fft512(&mut re, &mut im);
        assert!((re[0] - NFFT as f64).abs() < 1e-6);
        for bin in 1..NFFT {
            assert!(re[bin].abs() < 1e-6, "bin {bin} = {}", re[bin]);
            assert!(im[bin].abs() < 1e-6, "bin {bin} = {}", im[bin]);
        }

        re.fill(0.0);
        im.fill(0.0);
        for (i, value) in re.iter_mut().enumerate() {
            *value = if i % 2 == 0 { 1.0 } else { -1.0 };
        }
        fft512(&mut re, &mut im);
        assert!(re[0].abs() < 1e-6);
        assert!((re[NFFT / 2] - NFFT as f64).abs() < 1e-6);
    }

    #[test]
    fn chunk_rms_of_silence_and_tone() {
        assert_eq!(chunk_rms(&[0.0; CHUNK_SAMPLES]), 0.0);
        let tone: Vec<f32> = (0..CHUNK_SAMPLES)
            .map(|i| if i % 2 == 0 { 100.0 } else { -100.0 })
            .collect();
        assert!((chunk_rms(&tone) - 100.0).abs() < 0.001);
    }

    #[test]
    fn mel_points_match_reference_layout() {
        let points = mel_points();
        assert_eq!(points.len(), MEL_BINS + 2);
        assert!((points[0] - 20.0).abs() < 0.001);
        assert!((points[MEL_BINS + 1] - 8000.0).abs() < 0.001);
        for pair in points.windows(2) {
            assert!(pair[1] > pair[0]);
        }
    }

    #[test]
    fn mel_filter_layout() {
        let filters = mel_filters();
        assert_eq!(filters.len(), MEL_BINS);
        assert_eq!(filters[0].len(), NFFT / 2 + 1);
        assert!(filters[0][0] <= 1.0);
        assert!(filters[MEL_BINS - 1].iter().all(|v| *v >= 0.0 && *v <= 1.0));
    }

    #[test]
    fn marusia_wakeword_model_loads_and_runs() {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/device-data/wakeword");
        let model = dir.join("kws.onnx");
        let state = dir.join("kws_state.npz");
        if !model.exists() || !state.exists() {
            eprintln!("wakeword fixture missing; skipping (run `just model-pull`)");
            return;
        }
        let mut detector =
            MarusiaDetector::load_from_paths(&model, &state, 0.93, 1, 0.0, Duration::ZERO)
                .expect("load converted Marusia model");
        let silence = vec![0.0f32; CHUNK_SAMPLES];
        let detected = detector
            .detect_chunk(&silence)
            .expect("run converted Marusia model");
        assert!(!detected, "silence must not trigger the wake word");
        assert!(detector.last_score() < 0.93);
    }

    #[test]
    fn marusia_reference_scores_if_env_set() {
        let (Ok(model), Ok(state), Ok(pcm)) = (
            std::env::var("CAPSULAD_KWS_ONNX"),
            std::env::var("CAPSULAD_KWS_STATE"),
            std::env::var("CAPSULAD_KWS_PCM"),
        ) else {
            return;
        };
        let raw = std::fs::read(pcm).expect("read test PCM");
        let samples: Vec<i16> = raw
            .as_chunks::<2>()
            .0
            .iter()
            .map(|c| i16::from_le_bytes([c[0], c[1]]))
            .collect();
        let mut detector = MarusiaDetector::load_from_paths(
            Path::new(&model),
            Path::new(&state),
            0.93,
            1,
            0.0,
            Duration::from_millis(2000),
        )
        .expect("load Marusia model");
        for chunk in samples.as_chunks::<CHUNK_SAMPLES>().0 {
            let floats: Vec<f32> = chunk.iter().map(|s| *s as f32).collect();
            let _ = detector.detect_chunk(&floats).expect("Marusia inference");
            println!("{:.6}", detector.last_score());
        }
    }
}
