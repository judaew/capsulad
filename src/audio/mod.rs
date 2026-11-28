//! Audio subsystem (spec 12): Symphonia decoding to interleaved s16le PCM,
//! PulseAudio output and volume control. Since 2026-11-23 the A2DP AAC data
//! plane is owned by capsula (`a2dp`): pure-Rust LATM/RTP depacketization and
//! Symphonia AAC decode, written into a buffered PulseAudio playback stream.
//! PA's Bluetooth modules are disabled so they cannot steal the transport.

pub mod a2dp;
pub mod airplay;
pub mod decode;
pub mod pcm;
pub mod pulse;

pub use decode::Decoder;
pub use pcm::{PcmChunk, PcmSpec};
pub use pulse::{PulseRecord, PulseSimple};
