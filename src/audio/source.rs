//! `PcmSource`: streaming source boundary above decoders/pipes, below output.
//! `PcmChunk` s16le, `PcmSpec`, no local resampling. no custom IPC.

use crate::audio::decode::Decoder;
use crate::audio::{PcmChunk, PcmSpec};
use crate::error::CapResult;

/// Streaming audio input. `Ok(None)` is EOF. Implementations return
/// interleaved s16le `PcmChunk`s; output/resampling belongs to `AudioOutput`.
pub trait PcmSource {
    fn spec(&self) -> PcmSpec;
    fn next_chunk(&mut self, chunk_frames_cap: usize) -> CapResult<Option<PcmChunk>>;
}

impl PcmSource for Decoder {
    fn spec(&self) -> PcmSpec {
        Decoder::spec(self)
    }

    fn next_chunk(&mut self, chunk_frames_cap: usize) -> CapResult<Option<PcmChunk>> {
        Decoder::next_chunk(self, chunk_frames_cap)
    }
}
