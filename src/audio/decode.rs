//! File decoding via Symphonia 0.6 (spec 12.2): probe -> track -> decoder ->
//! interleaved s16le PCM chunks. Pure Rust; Opus via `symphonia-opus`
//! registered in a custom registry (spec 6.2).

use std::sync::OnceLock;

use symphonia::core::codecs::CodecParameters;
use symphonia::core::codecs::audio::AudioDecoderOptions;
use symphonia::core::codecs::registry::CodecRegistry;
use symphonia::core::common::Tier;
use symphonia::core::errors::Error as SymError;
use symphonia::core::formats::probe::Hint;
use symphonia::core::formats::{FormatOptions, FormatReader};
use symphonia::core::io::MediaSourceStream;
use symphonia::core::meta::MetadataOptions;

use crate::audio::pcm::{PcmChunk, PcmSpec, downmix_to_stereo, validate_spec};
use crate::error::{CapError, CapResult};

/// Shared codec registry (built once): all enabled Symphonia codecs plus the
/// pure-Rust Opus decoder at the fallback tier.
pub fn codec_registry() -> &'static CodecRegistry {
    static REGISTRY: OnceLock<CodecRegistry> = OnceLock::new();
    REGISTRY.get_or_init(|| {
        let mut reg = CodecRegistry::new();
        symphonia::default::register_enabled_codecs(&mut reg);
        reg.register_audio_decoder_at_tier::<symphonia_opus::OpusDecoder>(Tier::Fallback);
        reg
    })
}

/// Streaming decoder for one file.
pub struct Decoder {
    format: Box<dyn FormatReader>,
    track_id: u32,
    decoder: Box<dyn symphonia::core::codecs::audio::AudioDecoder>,
    spec: PcmSpec,
    packet_no: u64,
    /// Remainder of a decoded packet that was larger than the requested chunk
    /// cap (FLAC allows block sizes up to 65536 frames; e.g. the stock
    /// `13_volume_touch.flac` decodes to frames bigger than the sounds lane's
    /// 4096-frame chunks). Splitting keeps the streaming interface intact
    /// instead of failing the whole sound (device report 2026-11-21).
    pending: Option<PcmChunk>,
}

impl Decoder {
    /// Open a file and prepare the first supported audio track.
    pub fn open(path: &std::path::Path) -> CapResult<Decoder> {
        let file = std::fs::File::open(path)
            .map_err(|e| CapError::Decode(format!("open {}: {e}", path.display())))?;
        Self::open_source(Box::new(file), &path.display().to_string())
    }

    /// Open any read+seek source (stdin for capplay --stdin uses a temp file
    /// upstream; here an in-memory source works too).
    pub fn open_source(
        source: Box<dyn symphonia::core::io::MediaSource>,
        label: &str,
    ) -> CapResult<Decoder> {
        let mss = MediaSourceStream::new(
            source,
            symphonia::core::io::MediaSourceStreamOptions::default(),
        );
        let mut hint = Hint::new();
        if let Some(ext) = std::path::Path::new(label)
            .extension()
            .and_then(|e| e.to_str())
        {
            hint.with_extension(ext);
        }
        let format = symphonia::default::get_probe()
            .probe(
                &hint,
                mss,
                FormatOptions::default(),
                MetadataOptions::default(),
            )
            .map_err(|e| CapError::Decode(format!("probe {label}: {e}")))?;

        // Select the first audio track (spec 12.2 step 3).
        let track = format
            .tracks()
            .iter()
            .find(|t| matches!(t.codec_params, Some(CodecParameters::Audio(_))))
            .ok_or_else(|| CapError::Decode(format!("{label}: no audio track")))?;
        let track_id = track.id;
        let CodecParameters::Audio(audio_params) =
            track.codec_params.clone().expect("checked above")
        else {
            unreachable!("filtered above");
        };

        let decoder = codec_registry()
            .make_audio_decoder(&audio_params, &AudioDecoderOptions::default())
            .map_err(|e| CapError::Decode(format!("{label}: codec init: {e}")))?;

        let spec = PcmSpec {
            rate: audio_params.sample_rate.unwrap_or(48_000),
            channels: audio_params.channels.map(|c| c.count() as u16).unwrap_or(2),
        };
        validate_spec(spec)?;

        Ok(Decoder {
            format,
            track_id,
            decoder,
            spec,
            packet_no: 0,
            pending: None,
        })
    }

    pub fn spec(&self) -> PcmSpec {
        self.spec
    }

    /// Decode the next chunk of PCM. `Ok(None)` = end of stream.
    ///
    /// Recoverable packet errors are logged and skipped (spec 12.2 step 8);
    /// `ResetRequired` resets the decoder; other errors are fatal to this
    /// decoder (worker decides what to do next).
    ///
    /// A decoded packet larger than `chunk_frames_cap` frames is split into
    /// several consecutive chunks (never an error).
    pub fn next_chunk(&mut self, chunk_frames_cap: usize) -> CapResult<Option<PcmChunk>> {
        if chunk_frames_cap == 0 {
            return Err(CapError::Decode("chunk capacity must be > 0".into()));
        }
        // First serve the remainder of a previously oversized packet.
        if let Some(rest) = self.pending.take() {
            return Ok(Some(self.split_chunk(rest, chunk_frames_cap)));
        }
        loop {
            let packet = match self.format.next_packet() {
                Ok(Some(p)) => p,
                Ok(None) => return Ok(None),
                Err(SymError::IoError(e)) if e.kind() == std::io::ErrorKind::UnexpectedEof => {
                    return Ok(None);
                }
                Err(e) => return Err(CapError::Decode(format!("packet: {e}"))),
            };
            if packet.track_id != self.track_id {
                continue; // skip non-audio tracks
            }
            self.packet_no += 1;
            match self.decoder.decode(&packet) {
                Ok(buf_ref) => {
                    let chunk = convert_buf(&buf_ref)?;
                    if chunk.data.is_empty() {
                        continue;
                    }
                    return Ok(Some(self.split_chunk(chunk, chunk_frames_cap)));
                }
                Err(SymError::ResetRequired) => {
                    tracing::debug!(packet = self.packet_no, "decoder reset required");
                    self.decoder.reset();
                    continue;
                }
                Err(SymError::DecodeError(e)) => {
                    tracing::warn!(packet = self.packet_no, error = %e,
                        "corrupt packet skipped");
                    continue;
                }
                Err(SymError::IoError(e)) if e.kind() == std::io::ErrorKind::UnexpectedEof => {
                    return Ok(None);
                }
                Err(e) => return Err(CapError::Decode(format!("decode: {e}"))),
            }
        }
    }

    /// Split `chunk` into at most `cap` frames: the head is returned, the
    /// tail is stored in `pending` for the following calls.
    fn split_chunk(&mut self, chunk: PcmChunk, cap: usize) -> PcmChunk {
        let stride = chunk.spec.channels.max(1) as usize;
        let max_samples = cap.saturating_mul(stride);
        if chunk.data.len() <= max_samples {
            return chunk;
        }
        let mut head = chunk.data;
        let tail = head.split_off(max_samples);
        self.pending = Some(PcmChunk {
            spec: chunk.spec,
            data: tail,
        });
        PcmChunk {
            spec: chunk.spec,
            data: head,
        }
    }

    /// Flush decoder-internal state at EOF (spec 12.2 step 7: do not lose
    /// the last frames). Symphonia's decoders hold no pending output beyond
    /// the last decoded packet; calling finalize captures diagnostics.
    pub fn finalize(&mut self) {
        let res = self.decoder.finalize();
        if let Some(verify) = res.verify_ok {
            tracing::debug!(verify = ?verify, "decoder finalize");
        }
    }
}

/// Convert a decoded generic buffer into interleaved i16 PCM.
pub(crate) fn convert_buf(
    buf_ref: &symphonia::core::audio::GenericAudioBufferRef<'_>,
) -> CapResult<PcmChunk> {
    let spec = buf_ref.spec();
    let rate = spec.rate();
    let channels = spec.channels().count() as u16;
    let out_spec = PcmSpec { rate, channels };
    validate_spec(out_spec)?;

    let frames = buf_ref.frames();
    // spec 12.3: mono stays mono, stereo stays stereo; >2 channels -> explicit
    // error (no silent truncation). Downmixing happens on explicit request.
    if channels > 2 {
        return Err(CapError::UnsupportedChannelLayout(channels as usize));
    }

    let mut data = vec![0i16; frames * channels as usize];
    buf_ref.copy_to_slice_interleaved::<i16, _>(&mut data[..]);
    Ok(PcmChunk {
        spec: out_spec,
        data,
    })
}

/// Decode an entire file to a single PCM buffer (capplay, tests).
pub fn decode_file(path: &std::path::Path) -> CapResult<(PcmSpec, Vec<i16>)> {
    let mut dec = Decoder::open(path)?;
    let spec = dec.spec();
    let mut all: Vec<i16> = Vec::new();
    while let Some(chunk) = dec.next_chunk(1 << 20)? {
        let (s, d) = downmix_to_stereo(chunk.spec, &chunk.data)?;
        if s.channels != spec.channels {
            return Err(CapError::UnsupportedChannelLayout(s.channels as usize));
        }
        all.extend(d);
    }
    dec.finalize();
    Ok((spec, all))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture(name: &str) -> std::path::PathBuf {
        std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/device-data")
            .join(name)
    }

    fn synthetic(name: &str) -> std::path::PathBuf {
        std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures")
            .join(name)
    }

    #[test]
    fn registry_has_opus() {
        // symphonia-opus registered: the Opus codec id must resolve.
        let reg = codec_registry();
        let opus_id = symphonia::core::codecs::audio::well_known::CODEC_ID_OPUS;
        assert!(
            reg.get_audio_decoder(opus_id).is_some(),
            "opus decoder must be registered"
        );
    }

    #[test]
    fn decode_wav_fixture() {
        let (spec, data) = decode_file(&synthetic("generated.wav")).expect("wav decode");
        assert!(spec.rate >= 8000);
        assert_eq!(spec.channels, 1);
        assert!(!data.is_empty());
    }

    #[test]
    fn decode_flac_fixture() {
        let (spec, data) = decode_file(&fixture("13_volume_touch.flac")).expect("flac decode");
        assert_eq!(spec.rate, 48000);
        assert_eq!(spec.channels, 1);
        assert!(data.len() > 10_000);
    }

    #[test]
    fn oversized_packets_are_split_not_failed() {
        // Regression (2026-11-21 device report): `13_volume_touch.flac` has
        // packets larger than the sounds lane chunk cap; the old code failed
        // with "decoded buffer exceeds chunk capacity".
        let mut dec = Decoder::open(&fixture("13_volume_touch.flac")).expect("open");
        let cap = 1024usize;
        let mut total = 0usize;
        let mut max_frames = 0usize;
        while let Some(chunk) = dec.next_chunk(cap).expect("chunk") {
            assert!(chunk.data.len() <= cap * chunk.spec.channels as usize);
            max_frames = max_frames.max(chunk.data.len() / chunk.spec.channels as usize);
            total += chunk.data.len();
        }
        dec.finalize();
        let (_, full) = decode_file(&fixture("13_volume_touch.flac")).expect("full decode");
        assert_eq!(total, full.len(), "splitting must preserve every sample");
        assert!(max_frames > 0);
    }

    #[test]
    fn decode_opus_fixture() {
        let (spec, data) = decode_file(&fixture("SPKR_27.opus")).expect("opus decode");
        // Opus decodes at its internal 48 kHz rate; the original rate stays
        // in the Ogg header metadata (PulseAudio resamples toward the sink).
        assert_eq!(spec.rate, 48000);
        assert_eq!(spec.channels, 1);
        assert!(!data.is_empty());
    }

    #[test]
    fn decode_mp3_fixture() {
        let (spec, data) = decode_file(&fixture("call_connected_070518_01.mp3")).expect("mp3");
        assert_eq!(spec.rate, 16000);
        assert!(!data.is_empty());
    }

    #[test]
    fn decode_vorbis_fixture() {
        let (spec, data) = decode_file(&synthetic("generated.ogg")).expect("vorbis");
        assert_eq!(spec.rate, 48000);
        assert_eq!(spec.channels, 2);
        assert!(!data.is_empty());
    }

    #[test]
    fn decode_m4a_fixture() {
        let (spec, data) = decode_file(&synthetic("generated.m4a")).expect("m4a");
        assert_eq!(spec.rate, 44100);
        assert_eq!(spec.channels, 2);
        assert!(!data.is_empty());
    }

    #[test]
    fn missing_file_is_clean_error() {
        let r = decode_file(std::path::Path::new("/nonexistent/file.flac"));
        assert!(matches!(r, Err(CapError::Decode(_))));
    }
}
