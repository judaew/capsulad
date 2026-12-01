//! PCM representation between decoder and PulseAudio (spec 12.3):
//! signed 16-bit little-endian, interleaved, mono or stereo, at the decoded
//! sample rate (no resampling — PulseAudio resamples toward the sink).

use crate::error::{CapError, CapResult};

/// Overwrite `out` with little-endian s16 samples from `bytes`.
/// Odd trailing bytes are ignored, matching `chunks_exact(2)`.
pub fn decode_le_i16(bytes: &[u8], out: &mut Vec<i16>) {
    out.clear();
    out.extend(
        bytes
            .as_chunks::<2>()
            .0
            .iter()
            .map(|c| i16::from_le_bytes([c[0], c[1]])),
    );
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PcmSpec {
    pub rate: u32,
    pub channels: u16,
}

#[derive(Debug, Clone)]
pub struct PcmChunk {
    pub spec: PcmSpec,
    /// Interleaved samples, little-endian host order (x86_64/aarch64 LE).
    pub data: Vec<i16>,
}

impl PcmChunk {
    pub fn frames(&self) -> usize {
        if self.spec.channels == 0 {
            0
        } else {
            self.data.len() / self.spec.channels as usize
        }
    }

    pub fn bytes(&self) -> &[u8] {
        // i16 slice viewed as LE bytes (aarch64 target is LE).
        unsafe { std::slice::from_raw_parts(self.data.as_ptr().cast::<u8>(), self.data.len() * 2) }
    }

    /// Apply a 0..=100 percentage gain in place (system-sounds volume).
    /// Independent of the PulseAudio sink volume used for music, so a BT
    /// source reporting 100% cannot make UI sounds deafening. PulseAudio maps
    /// its own percentage cubically (`40%` -> `0.4³` -> -23.88 dB); use the
    /// same curve here so `sys_volume = 40` sounds as loud as `mus_volume = 40`
    /// instead of ~16 dB louder.
    pub fn apply_gain(&mut self, pct: u32) {
        if pct >= 100 || self.data.is_empty() {
            return;
        }
        let gain = (pct as f64 / 100.0).powi(3);
        for sample in &mut self.data {
            *sample = (*sample as f64 * gain)
                .round()
                .clamp(i16::MIN as f64, i16::MAX as f64) as i16;
        }
    }
}

/// Controlled multichannel downmix to stereo (spec 12.3): averages all planes
/// pairwise into L/R; explicit, never silent channel truncation.
pub fn downmix_to_stereo(spec: PcmSpec, data: &[i16]) -> CapResult<(PcmSpec, Vec<i16>)> {
    if spec.channels <= 2 {
        return Ok((spec, data.to_vec()));
    }
    // Multichannel: average planes into stereo.
    let ch = spec.channels as usize;
    let frames = data.len() / ch;
    let mut out = Vec::with_capacity(frames * 2);
    for f in 0..frames {
        let mut l = 0i64;
        let mut r = 0i64;
        for c in 0..ch {
            let s = data[f * ch + c] as i64;
            if c % 2 == 0 {
                l += s;
            } else {
                r += s;
            }
        }
        let lcount = ch.div_ceil(2);
        let rcount = ch / 2;
        let clamp = |v: i64| v.clamp(i16::MIN as i64, i16::MAX as i64) as i16;
        out.push(clamp(l / lcount as i64));
        out.push(clamp(r / rcount as i64));
    }
    tracing::info!(
        from_channels = spec.channels,
        "downmixed multichannel audio to stereo (controlled average)"
    );
    Ok((
        PcmSpec {
            rate: spec.rate,
            channels: 2,
        },
        out,
    ))
}

/// Validate a decoded PCM spec before opening a Pulse stream.
pub fn validate_spec(spec: PcmSpec) -> CapResult<()> {
    if spec.rate == 0 || spec.rate > 384_000 {
        return Err(CapError::Decode(format!(
            "invalid sample rate {}",
            spec.rate
        )));
    }
    if spec.channels == 0 || spec.channels > 8 {
        return Err(CapError::Decode(format!(
            "invalid channel count {}",
            spec.channels
        )));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mono_and_stereo_pass_through() {
        let spec = PcmSpec {
            rate: 44100,
            channels: 1,
        };
        let (s, d) = downmix_to_stereo(spec, &[100, -100]).unwrap();
        assert_eq!(s.channels, 1);
        assert_eq!(d.len(), 2);

        let spec = PcmSpec {
            rate: 48000,
            channels: 2,
        };
        let (s, d) = downmix_to_stereo(spec, &[1, 2, 3, 4]).unwrap();
        assert_eq!(s.channels, 2);
        assert_eq!(d, vec![1, 2, 3, 4]);
    }

    #[test]
    fn multichannel_downmix_averages() {
        let spec = PcmSpec {
            rate: 48000,
            channels: 4,
        };
        // 2 frames: L=(10, 20) R=(30, 40) quad.
        let data = [10i16, 30, 20, 40];
        let (s, d) = downmix_to_stereo(spec, &data).unwrap();
        assert_eq!(s.channels, 2);
        // L = avg(10, 20) = 15; R = avg(30, 40) = 35.
        assert_eq!(d, vec![15, 35]);
    }

    #[test]
    fn downmix_clamps() {
        let spec = PcmSpec {
            rate: 48000,
            channels: 4,
        };
        let data = [i16::MAX, i16::MAX, i16::MAX, i16::MAX];
        let (_, d) = downmix_to_stereo(spec, &data).unwrap();
        assert_eq!(d[0], i16::MAX);
    }

    #[test]
    fn spec_validation() {
        assert!(
            validate_spec(PcmSpec {
                rate: 48000,
                channels: 2
            })
            .is_ok()
        );
        assert!(
            validate_spec(PcmSpec {
                rate: 0,
                channels: 2
            })
            .is_err()
        );
        assert!(
            validate_spec(PcmSpec {
                rate: 48000,
                channels: 0
            })
            .is_err()
        );
    }

    #[test]
    fn chunk_bytes_are_le() {
        let chunk = PcmChunk {
            spec: PcmSpec {
                rate: 8000,
                channels: 1,
            },
            data: vec![0x1234],
        };
        assert_eq!(chunk.bytes(), &[0x34, 0x12]);
        assert_eq!(chunk.frames(), 1);
    }

    #[test]
    fn gain_scales_and_clamps() {
        let spec = PcmSpec {
            rate: 44100,
            channels: 2,
        };
        let mut chunk = PcmChunk {
            spec,
            data: vec![1000, -1000, 32767, -32768],
        };
        chunk.apply_gain(40);
        // 40% on the same cubic curve PulseAudio uses for sink volume.
        assert_eq!(chunk.data, vec![64, -64, 2097, -2097]);
        chunk.apply_gain(100);
        assert_eq!(chunk.data, vec![64, -64, 2097, -2097]);
        chunk.apply_gain(0);
        assert!(chunk.data.iter().all(|s| *s == 0));
    }
}
