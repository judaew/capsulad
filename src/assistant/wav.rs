//! Minimal PCM WAV writer for the assistant.
//!
//! Capture is 16 kHz mono s16le and the WAV header declares exactly that —
//! no speed-up trick or resampling (docs/assistant.md).

fn push_u32(out: &mut Vec<u8>, v: u32) {
    out.extend_from_slice(&v.to_le_bytes());
}

fn push_u16(out: &mut Vec<u8>, v: u16) {
    out.extend_from_slice(&v.to_le_bytes());
}

/// Encode mono s16le samples as a PCM WAV with an arbitrary declared rate.
pub fn encode_wav(samples: &[i16], sample_rate: u32) -> Vec<u8> {
    let data_bytes = (samples.len() as u32).saturating_mul(2);
    let mut out = Vec::with_capacity(44 + data_bytes as usize);
    out.extend_from_slice(b"RIFF");
    push_u32(&mut out, 36 + data_bytes);
    out.extend_from_slice(b"WAVE");
    out.extend_from_slice(b"fmt ");
    push_u32(&mut out, 16); // PCM fmt chunk size
    push_u16(&mut out, 1); // PCM
    push_u16(&mut out, 1); // mono
    push_u32(&mut out, sample_rate);
    push_u32(&mut out, sample_rate.saturating_mul(2)); // byte rate
    push_u16(&mut out, 2); // block align
    push_u16(&mut out, 16); // bits per sample
    out.extend_from_slice(b"data");
    push_u32(&mut out, data_bytes);
    for s in samples {
        out.extend_from_slice(&s.to_le_bytes());
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wav_header_declares_the_requested_rate() {
        let wav = encode_wav(&[0, 1, -1], 20_000);
        assert_eq!(&wav[..4], b"RIFF");
        assert_eq!(&wav[8..12], b"WAVE");
        assert_eq!(&wav[24..28], &20_000u32.to_le_bytes());
        assert_eq!(&wav[40..44], &6u32.to_le_bytes());
        assert_eq!(wav.len(), 50);
    }
}
