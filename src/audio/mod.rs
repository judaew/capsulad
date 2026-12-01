//! Audio subsystem (spec 12): Symphonia decoding to interleaved s16le PCM,
//! PulseAudio output and volume control. Since 2026-11-23 the A2DP AAC data
//! plane is owned by capsula (`a2dp`): pure-Rust LATM/RTP depacketization and
//! Symphonia AAC decode, written into a buffered PulseAudio playback stream.
//! PA's Bluetooth modules are disabled so they cannot steal the transport.
//!
//! Submodules are implementation details. Callers use the re-exports below.

pub(crate) mod a2dp;
pub(crate) mod airplay;
pub(crate) mod decode;
pub(crate) mod pcm;
pub(crate) mod pulse;
pub mod source;
pub(crate) mod volume;

pub use airplay::{AirplayEvent, AirplayService};
pub use decode::{Decoder, decode_file};
pub use pcm::{PcmChunk, PcmSpec, validate_spec};
pub use pulse::{PulseRecord, PulseSimple};
pub use source::PcmSource;
pub use volume::{PulseVolume, VolumeApi, VolumeSource};
