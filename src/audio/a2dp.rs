//! Pure-Rust A2DP AAC sink data plane.
//!
//! BlueZ hands us an L2CAP socket carrying RTP packets whose payload is a raw
//! A2DP LATM stream (AAC-LC, MPEG-2/MPEG-4 object types, MCP1 with in-band
//! `StreamMuxConfig`). There is no LOAS sync layer and no A2DP media header for
//! AAC: the 12-byte RTP header is followed directly by an `AudioMuxElement`.
//! This module:
//!
//! 1. depacketizes RTP (12-byte header only);
//! 2. parses raw `AudioMuxElement`s and extracts AAC access units plus the
//!    `AudioSpecificConfig` from the in-band `StreamMuxConfig`;
//! 3. feeds those AUs to Symphonia's pure-Rust AAC decoder;
//! 4. writes interleaved s16le PCM into a generously buffered PulseAudio
//!    playback stream.
//!
//! There is no C codec and no PulseAudio Bluetooth module in this path: capsula
//! owns the `MediaEndpoint1` and the `MediaTransport1` fd. The control plane
//! (AVRCP, volume, pairing, LEDs) stays in `crate::bluetooth`.
//!
//! References: ISO/IEC 14496-3 `StreamMuxConfig`, BlueZ `a2dp-codecs.h`,
//! BlueALSA `a2dp-aac.c` / `rtp.c`, MediaInfo `File_Aac_Main.cpp`.

use std::os::fd::{AsRawFd, OwnedFd};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use symphonia::core::audio::layouts;
use symphonia::core::codecs::audio::well_known::CODEC_ID_AAC;
use symphonia::core::codecs::audio::{AudioCodecParameters, AudioDecoderOptions};
use symphonia::core::errors::Error as SymError;
use symphonia::core::packet::PacketRef;
use symphonia::core::units::{Duration as SymDuration, Timestamp as SymTimestamp};

use crate::audio::decode::{codec_registry, convert_buf};
use crate::audio::pulse::{PulseBufferConfig, PulseSimple};
use crate::audio::{PcmChunk, PcmSpec};
use crate::config::Config;
use crate::error::{CapError, CapResult};

/// BlueZ A2DP codec id for MPEG-2/4 AAC (`A2DP_CODEC_MPEG24`).
pub const AAC_CODEC_ID: u8 = 0x02;
/// A2DP sink UUID (the transport that carries audio).
pub const A2DP_SINK_UUID: &str = "0000110b-0000-1000-8000-00805f9b34fb";
/// D-Bus object path of our endpoint (registered via `Media1.RegisterEndpoint`).
pub const ENDPOINT_PATH: &str = "/org/capsula/A2dpAacSink";

/// A2DP encodes the bit rate as a 23-bit field in bits per second.
const AAC_BITRATE_MASK: u32 = 0x7f_ffff;
/// Largest whole kbps value that fits in the bit-rate field.
pub const AAC_MAX_BITRATE_KBPS: u32 = AAC_BITRATE_MASK / 1000;

/// Capabilities blob (BlueZ `a2dp_aac_t`, little-endian bitfields):
/// MPEG-4 + MPEG-2 AAC-LC; 44.1 + 48 kHz; stereo + mono; VBR with a
/// configurable maximum peak bit rate (`0` = bit rate unknown).
///
/// byte0 = object type 0xc0; byte1 = frequency1; byte2 = frequency2 | channels;
/// byte3 = vbr | bitrate1; bytes4..5 = bitrate2/3.
pub fn aac_capabilities(max_bitrate_kbps: u32) -> [u8; 6] {
    encode_aac_config(
        AAC_OBJECT_TYPE_MPEG2_AAC_LC | AAC_OBJECT_TYPE_MPEG4_AAC_LC,
        AAC_FREQ_44100 | AAC_FREQ_48000,
        AAC_CHANNELS_MONO | AAC_CHANNELS_STEREO,
        true,
        aac_bitrate_bps(max_bitrate_kbps),
    )
}

/// BlueZ AAC object type bits (`profiles/audio/a2dp-codecs.h`).
const AAC_OBJECT_TYPE_MPEG2_AAC_LC: u8 = 0x80;
const AAC_OBJECT_TYPE_MPEG4_AAC_LC: u8 = 0x40;

/// Sampling frequency bitmask values we advertise.
const AAC_FREQ_44100: u16 = 0x0010;
const AAC_FREQ_48000: u16 = 0x0008;

/// Channel bits: mono = 0x02, stereo = 0x01 (BlueZ `AAC_CHANNELS_*`).
const AAC_CHANNELS_MONO: u8 = 0x02;
const AAC_CHANNELS_STEREO: u8 = 0x01;

fn aac_frequency(caps: &[u8]) -> u16 {
    ((caps[1] as u16) << 4) | (((caps[2] >> 4) & 0x0f) as u16)
}

fn aac_channels(caps: &[u8]) -> u8 {
    (caps[2] >> 2) & 0x03
}

fn aac_vbr(caps: &[u8]) -> bool {
    caps[3] & 0x80 != 0
}

fn aac_bitrate(caps: &[u8]) -> u32 {
    (((caps[3] & 0x7f) as u32) << 16) | ((caps[4] as u32) << 8) | caps[5] as u32
}

fn aac_bitrate_bps(kbps: u32) -> u32 {
    kbps.saturating_mul(1000).min(AAC_BITRATE_MASK)
}

/// Both sides advertise a maximum peak rate; `0` means the rate is unknown.
/// A known value on either side becomes the ceiling for the configuration.
fn aac_selected_bitrate(peer_bps: u32, local_bps: u32) -> u32 {
    match (peer_bps, local_bps) {
        (0, local) => local,
        (peer, 0) => peer,
        (peer, local) => peer.min(local),
    }
}

fn encode_aac_config(object: u8, freq: u16, channels: u8, vbr: bool, bitrate: u32) -> [u8; 6] {
    let frequency1 = ((freq >> 4) & 0xff) as u8;
    let frequency2 = (freq & 0x0f) as u8;
    let byte2 = (frequency2 << 4) | ((channels & 0x03) << 2);
    let byte3 = (((bitrate >> 16) & 0x7f) as u8) | if vbr { 0x80 } else { 0 };
    [
        object,
        frequency1,
        byte2,
        byte3,
        (bitrate >> 8) as u8,
        bitrate as u8,
    ]
}

/// Pick a configuration that is a subset of both our capabilities and the
/// peer's. Phones usually send us our own MPEG-4 blob; Windows/laptop sources
/// commonly advertise only MPEG-2 AAC-LC (`0x80`), which we decode just as well
/// because AAC-LC is the same core codec in both versions of MPEG.
pub fn select_configuration(peer: &[u8], max_bitrate_kbps: u32) -> Vec<u8> {
    let caps = aac_capabilities(max_bitrate_kbps);
    if peer.len() < 6 {
        // Some stacks truncate trailing zero bitrate bytes; pad them so the
        // intersection still works.
        let mut padded = peer.to_vec();
        padded.resize(6, 0);
        return select_configuration(&padded, max_bitrate_kbps);
    }

    let object = peer[0] & caps[0];
    let freq = aac_frequency(peer) & aac_frequency(&caps);
    let channels = aac_channels(peer) & aac_channels(&caps);
    let vbr = aac_vbr(peer) && aac_vbr(&caps);
    let bitrate = aac_selected_bitrate(aac_bitrate(peer), aac_bitrate(&caps));

    tracing::debug!(
        peer_object = peer[0],
        common_object = object,
        peer_freq = aac_frequency(peer),
        common_freq = freq,
        peer_channels = aac_channels(peer),
        common_channels = channels,
        vbr,
        bitrate,
        "AAC capability intersection"
    );

    if object == 0 || freq == 0 || channels == 0 {
        tracing::warn!(peer = ?peer, "no common AAC configuration; using our defaults");
        return caps.to_vec();
    }

    encode_aac_config(object, freq, channels, vbr, bitrate).to_vec()
}

// ---------------------------------------------------------------------------
// MSB-first bit reader/writer (MPEG-4 bitstream order)
// ---------------------------------------------------------------------------

fn decode_err(msg: &str) -> CapError {
    CapError::Decode(format!("A2DP AAC: {msg}"))
}

fn need_more_err(msg: &str) -> CapError {
    CapError::NeedMore(format!("A2DP AAC: {msg}"))
}

/// Bit-reader underflows mean the current `AudioMuxElement` is incomplete;
/// the caller must keep those bytes and wait for the next RTP packet. Match
/// the typed variant — never a message that Symphonia/a formatter may change.
fn need_more(err: &CapError) -> bool {
    matches!(err, CapError::NeedMore(_))
}

struct BitReader<'a> {
    buf: &'a [u8],
    pos: usize,
}

impl<'a> BitReader<'a> {
    fn new(buf: &'a [u8]) -> Self {
        BitReader { buf, pos: 0 }
    }

    fn bits_left(&self) -> usize {
        self.buf.len().saturating_mul(8).saturating_sub(self.pos)
    }

    fn read_bit(&mut self) -> CapResult<bool> {
        if self.pos >= self.buf.len() * 8 {
            return Err(need_more_err("bitstream underflow"));
        }
        let byte = self.buf[self.pos / 8];
        let shift = 7 - (self.pos % 8);
        self.pos += 1;
        Ok((byte >> shift) & 1 == 1)
    }

    fn read_bits(&mut self, n: u32) -> CapResult<u32> {
        if n > 32 {
            return Err(decode_err("bit field too wide"));
        }
        if self.bits_left() < n as usize {
            return Err(need_more_err("bitstream underflow"));
        }
        let mut value = 0u32;
        for _ in 0..n {
            value = (value << 1) | (self.read_bit()? as u32);
        }
        Ok(value)
    }

    /// Read `n` bytes from the current (possibly unaligned) bit position.
    ///
    /// LATM packs `PayloadMux` directly after `PayloadLengthInfo`; there is no
    /// byte alignment between them in the general case. Reading 8 bits at a
    /// time reconstructs the access unit correctly regardless of alignment.
    fn read_bytes(&mut self, n: usize) -> CapResult<Vec<u8>> {
        let mut bytes = Vec::with_capacity(n);
        for _ in 0..n {
            bytes.push(self.read_bits(8)? as u8);
        }
        Ok(bytes)
    }

    fn skip(&mut self, n: usize) -> CapResult<()> {
        if self.bits_left() < n {
            return Err(need_more_err("skip underflow"));
        }
        self.pos += n;
        Ok(())
    }

    fn align(&mut self) -> CapResult<()> {
        let pad = (8 - (self.pos % 8)) % 8;
        self.skip(pad)
    }
}

#[derive(Default)]
struct BitWriter {
    bytes: Vec<u8>,
    current: u8,
    used: u8,
}

impl BitWriter {
    fn put(&mut self, value: u32, n: u8) {
        for i in (0..n).rev() {
            self.current = (self.current << 1) | ((value >> i) & 1) as u8;
            self.used += 1;
            if self.used == 8 {
                self.bytes.push(self.current);
                self.current = 0;
                self.used = 0;
            }
        }
    }

    fn finish(mut self) -> Vec<u8> {
        if self.used > 0 {
            self.bytes.push(self.current << (8 - self.used));
        }
        self.bytes
    }
}

// ---------------------------------------------------------------------------
// AudioSpecificConfig + StreamMuxConfig (raw LATM)
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq, Eq)]
struct Asc {
    /// Raw bitstring starting at `audioObjectType`, padded to whole bytes.
    /// This is exactly the `extra_data` format Symphonia's AAC decoder reads.
    bytes: Vec<u8>,
    sample_rate: u32,
    channels: u16,
}

#[derive(Clone, Debug)]
struct StreamInfo {
    frame_length_type: u8,
    /// Only meaningful for `frame_length_type == 1`.
    frame_length: u16,
}

#[derive(Clone, Debug)]
struct MuxConfig {
    audio_mux_version_a: bool,
    all_streams_same_time_framing: bool,
    num_subframes: u8,
    /// `[program][layer]`
    streams: Vec<Vec<StreamInfo>>,
    asc: Option<Asc>,
}

#[derive(Clone, Debug)]
struct AccessUnit {
    data: Vec<u8>,
    asc: Asc,
}

fn sample_rate_for_index(index: u32) -> CapResult<u32> {
    const RATES: [u32; 13] = [
        96000, 88200, 64000, 48000, 44100, 32000, 24000, 22050, 16000, 12000, 11025, 8000, 7350,
    ];
    RATES
        .get(index as usize)
        .copied()
        .ok_or_else(|| decode_err("invalid sampling frequency index"))
}

fn read_audio_object_type(r: &mut BitReader<'_>) -> CapResult<u32> {
    let mut object = r.read_bits(5)?;
    if object == 31 {
        object = 32 + r.read_bits(6)?;
    }
    Ok(object)
}

/// Parse an `AudioSpecificConfig`. When `asc_len` is `Some`, the
/// `StreamMuxConfig` gave us an explicit bit length (mandatory for
/// `audioMuxVersion == 1`); any trailing bits belong to the ASC and must be
/// skipped so the following `frameLengthType` is read from the right position.
fn parse_asc(r: &mut BitReader<'_>, asc_len: Option<usize>) -> CapResult<Asc> {
    let start = r.pos;
    let object = read_audio_object_type(r)?;
    // Symphonia's AAC decoder accepts AAC-LC only (plus a few ER variants we
    // never advertise). SBR/HE-AAC and >2 channels are unsupported by design.
    if object != 2 {
        return Err(decode_err(&format!(
            "unsupported audio object type {object}"
        )));
    }
    let index = r.read_bits(4)?;
    let sample_rate = if index == 15 {
        r.read_bits(24)?
    } else {
        sample_rate_for_index(index)?
    };
    let channel_config = r.read_bits(4)?;
    let channels = match channel_config {
        1 => 1,
        2 => 2,
        other => return Err(decode_err(&format!("unsupported channel config {other}"))),
    };
    // GASpecificConfig for AAC-LC: frameLengthFlag, dependsOnCoreCoder,
    // extensionFlag. Only the 1024-frame, no-core, no-extension variant is
    // accepted so the ASC we rebuild is unambiguous for Symphonia.
    if r.read_bit()? || r.read_bit()? || r.read_bit()? {
        return Err(decode_err("unsupported GASpecificConfig"));
    }

    if let Some(len) = asc_len {
        let consumed = r.pos - start;
        if len < consumed {
            return Err(decode_err("ascLen shorter than AudioSpecificConfig"));
        }
        r.skip(len - consumed)?;
    }

    let mut w = BitWriter::default();
    w.put(2, 5);
    w.put(index, 4);
    if index == 15 {
        w.put(sample_rate, 24);
    }
    w.put(channel_config, 4);
    w.put(0, 1); // frameLengthFlag: 1024 samples
    w.put(0, 1); // dependsOnCoreCoder
    w.put(0, 1); // extensionFlag

    Ok(Asc {
        bytes: w.finish(),
        sample_rate,
        channels,
    })
}

/// `LatmGetValue()` from ISO 14496-3: 2-bit byte count minus one, then that
/// many big-endian bytes.
fn latm_get_value(r: &mut BitReader<'_>) -> CapResult<u32> {
    let bytes = r.read_bits(2)? as usize + 1;
    let mut value = 0u32;
    for _ in 0..bytes {
        value = (value << 8) | r.read_bits(8)?;
    }
    Ok(value)
}

fn parse_stream_mux_config(r: &mut BitReader<'_>) -> CapResult<MuxConfig> {
    let audio_mux_version = r.read_bit()?;
    let audio_mux_version_a = if audio_mux_version {
        r.read_bit()?
    } else {
        false
    };
    if audio_mux_version_a {
        return Err(decode_err("audioMuxVersionA is unsupported"));
    }
    if audio_mux_version {
        let _tara_buffer_fullness = latm_get_value(r)?;
    }

    let all_streams_same_time_framing = r.read_bit()?;
    let num_subframes = r.read_bits(6)? as u8;
    let num_program = r.read_bits(4)? as u8;
    if num_program > 0 {
        return Err(decode_err("multiple LATM programs are unsupported"));
    }
    let num_layer = r.read_bits(3)? as u8;
    if num_layer > 0 {
        return Err(decode_err("multiple LATM layers are unsupported"));
    }

    // For audioMuxVersion 1 the ASC length is signalled explicitly. FDK-AAC
    // (the encoder used by BlueALSA and most laptop sources) emits 22 bits for
    // AAC-LC: the usual 16-bit ASC plus six trailing bits.
    let asc_len = if audio_mux_version {
        Some(latm_get_value(r)? as usize)
    } else {
        None
    };
    let asc = parse_asc(r, asc_len)?;

    let frame_length_type = r.read_bits(3)? as u8;
    let frame_length = match frame_length_type {
        0 => {
            let _latm_buffer_fullness = r.read_bits(8)?;
            0
        }
        1 => r.read_bits(9)? as u16,
        other => {
            return Err(decode_err(&format!(
                "unsupported LATM frameLengthType {other}"
            )));
        }
    };
    let streams = vec![vec![StreamInfo {
        frame_length_type,
        frame_length,
    }]];

    let other_data_present = r.read_bit()?;
    let other_data_len_bits = if other_data_present {
        if audio_mux_version {
            latm_get_value(r)? as usize
        } else {
            let mut len = 0usize;
            loop {
                let escaped = r.read_bit()?;
                len = (len << 8) | r.read_bits(8)? as usize;
                if !escaped {
                    break len;
                }
            }
        }
    } else {
        0
    };
    if other_data_len_bits > r.bits_left() {
        return Err(decode_err("otherData longer than frame"));
    }
    r.skip(other_data_len_bits)?;
    if r.read_bit()? {
        r.skip(8)?; // crcCheckSum
    }

    Ok(MuxConfig {
        audio_mux_version_a,
        all_streams_same_time_framing,
        num_subframes,
        streams,
        asc: Some(asc),
    })
}

fn payload_length(r: &mut BitReader<'_>, stream: &StreamInfo) -> CapResult<usize> {
    match stream.frame_length_type {
        0 => {
            let mut len = 0usize;
            loop {
                let byte = r.read_bits(8)? as usize;
                len += byte;
                if byte != 255 {
                    return Ok(len);
                }
            }
        }
        1 => Ok(stream.frame_length as usize),
        other => Err(decode_err(&format!(
            "unsupported LATM frameLengthType {other}"
        ))),
    }
}

#[derive(Default)]
pub struct LatmParser {
    config: Option<MuxConfig>,
    asc: Option<Asc>,
}

impl LatmParser {
    /// Parse every complete raw `AudioMuxElement` in `buf`. Returns the access
    /// units and the number of bytes fully consumed; the caller keeps the
    /// trailing partial element for the next call.
    fn parse(&mut self, buf: &[u8]) -> (Vec<AccessUnit>, usize) {
        let mut units = Vec::new();
        let mut offset = 0usize;
        while buf.len().saturating_sub(offset) >= 2 {
            let mut r = BitReader::new(&buf[offset..]);
            match self.parse_audio_mux(&mut r) {
                Ok(unit) => {
                    units.push(unit);
                    let used = r.pos.div_ceil(8);
                    if used == 0 {
                        offset += 1;
                    } else {
                        offset += used;
                    }
                }
                Err(e) if need_more(&e) => break,
                Err(e) => {
                    tracing::debug!(error = %e, offset, "bad raw LATM element skipped");
                    offset += 1;
                }
            }
        }
        (units, offset)
    }

    fn parse_audio_mux(&mut self, r: &mut BitReader<'_>) -> CapResult<AccessUnit> {
        let use_same_stream_mux = r.read_bit()?;
        if !use_same_stream_mux {
            let config = parse_stream_mux_config(r)?;
            if let Some(new_asc) = &config.asc {
                if self.asc.as_ref() != Some(new_asc) {
                    tracing::info!(
                        sample_rate = new_asc.sample_rate,
                        channels = new_asc.channels,
                        "AAC stream configuration changed"
                    );
                    self.asc = Some(new_asc.clone());
                }
            }
            self.config = Some(config);
        }
        let config = self
            .config
            .as_ref()
            .ok_or_else(|| decode_err("no StreamMuxConfig yet"))?;
        if config.audio_mux_version_a || !config.all_streams_same_time_framing {
            return Err(decode_err("unsupported AudioMuxElement layout"));
        }
        let asc = self
            .asc
            .clone()
            .ok_or_else(|| decode_err("no AudioSpecificConfig yet"))?;

        let mut au = Vec::new();
        for _ in 0..=config.num_subframes {
            let mut lengths: Vec<Vec<usize>> = Vec::new();
            for layers in &config.streams {
                let mut row = Vec::new();
                for stream in layers {
                    row.push(payload_length(r, stream)?);
                }
                lengths.push(row);
            }
            for (pi, layers) in config.streams.iter().enumerate() {
                for (li, _stream) in layers.iter().enumerate() {
                    let len = lengths[pi][li];
                    if len == 0 {
                        continue;
                    }
                    let bytes = r.read_bytes(len)?;
                    if pi == 0 && li == 0 {
                        au.extend_from_slice(&bytes);
                    }
                }
            }
        }
        r.align()?;
        if au.is_empty() {
            return Err(decode_err("empty access unit"));
        }
        Ok(AccessUnit { data: au, asc })
    }
}

// ---------------------------------------------------------------------------
// RTP depacketizer
// ---------------------------------------------------------------------------

#[derive(Default)]
pub struct RtpDepay {
    /// Concatenated raw LATM bytes across RTP packets (packet boundaries do
    /// not necessarily match `AudioMuxElement` boundaries).
    stream: Vec<u8>,
    seq: Option<u16>,
    timestamp: Option<u32>,
    au_ticks: u32,
}

impl RtpDepay {
    pub fn new() -> Self {
        RtpDepay {
            au_ticks: 1024 * 90000 / 48000,
            ..Default::default()
        }
    }

    pub fn set_sample_rate(&mut self, rate: u32) {
        if rate > 0 {
            self.au_ticks = (1024u64 * 90000 / rate as u64).max(1) as u32;
        }
    }

    pub fn take_stream(&mut self) -> Vec<u8> {
        std::mem::take(&mut self.stream)
    }

    /// Append one RTP packet; returns the number of missing audio frames
    /// inferred from sequence/timestamp discontinuities (to be filled with
    /// silence by the caller).
    pub fn push(&mut self, packet: &[u8]) -> usize {
        if packet.len() < 13 {
            tracing::debug!(len = packet.len(), "short RTP packet ignored");
            return 0;
        }
        let version = packet[0] >> 6;
        if version != 2 {
            return 0;
        }
        let csrc_count = (packet[0] & 0x0f) as usize;
        let header_len = 12 + csrc_count * 4;
        if packet.len() <= header_len {
            return 0;
        }
        let seq = u16::from_be_bytes([packet[2], packet[3]]);
        let ts = u32::from_be_bytes([packet[4], packet[5], packet[6], packet[7]]);

        let mut missing = 0usize;
        if let (Some(last_seq), Some(last_ts)) = (self.seq, self.timestamp) {
            let seq_gap = seq.wrapping_sub(last_seq.wrapping_add(1));
            let seq_gap = if seq_gap < 64 { seq_gap as usize } else { 0 };
            let ts_delta = ts.wrapping_sub(last_ts);
            let ts_gap = if ts_delta < 1u32 << 31 {
                ((ts_delta as u64 + self.au_ticks as u64 / 2) / self.au_ticks as u64) as isize - 1
            } else {
                0
            };
            missing = seq_gap.max(ts_gap.max(0) as usize).min(4);
            if missing > 0 {
                // A partial AudioMuxElement spanning the gap is not usable.
                self.stream.clear();
                tracing::debug!(seq_gap, ts_gap, missing, "A2DP RTP discontinuity");
            }
        }
        self.seq = Some(seq);
        self.timestamp = Some(ts);

        // A2DP AAC has no 1-byte media header (unlike SBC): BlueZ/the source
        // puts the raw `AudioMuxElement` directly after the 12-byte RTP header.
        // The element's PayloadLengthInfo gives exact access-unit boundaries.
        self.stream.extend_from_slice(&packet[header_len..]);
        if self.stream.len() > 64 * 1024 {
            let keep = 32 * 1024;
            let drain = self.stream.len() - keep;
            self.stream.drain(..drain);
            tracing::warn!(drain, "A2DP LATM buffer overflow; dropping stale bytes");
        }
        missing
    }
}

// ---------------------------------------------------------------------------
// Decoder + PulseAudio output
// ---------------------------------------------------------------------------

struct AacDecoder {
    decoder: Box<dyn symphonia::core::codecs::audio::AudioDecoder>,
    asc: Asc,
}

impl AacDecoder {
    fn new(asc: &Asc) -> CapResult<Self> {
        let mut params = AudioCodecParameters::new();
        params.codec = CODEC_ID_AAC;
        params.sample_rate = Some(asc.sample_rate);
        params.channels = Some(if asc.channels == 1 {
            layouts::CHANNEL_LAYOUT_MONO
        } else {
            layouts::CHANNEL_LAYOUT_STEREO
        });
        params.extra_data = Some(asc.bytes.clone().into_boxed_slice());
        let decoder = codec_registry()
            .make_audio_decoder(&params, &AudioDecoderOptions::default())
            .map_err(|e| CapError::Decode(format!("A2DP AAC decoder init: {e}")))?;
        Ok(AacDecoder {
            decoder,
            asc: asc.clone(),
        })
    }

    fn decode(&mut self, au: &AccessUnit) -> CapResult<PcmChunk> {
        let packet = PacketRef::new(0, SymTimestamp::ZERO, SymDuration::new(1024), &au.data);
        match self.decoder.decode_ref(&packet) {
            Ok(buf) => convert_buf(&buf),
            Err(SymError::ResetRequired) => {
                self.decoder.reset();
                let buf = self
                    .decoder
                    .decode_ref(&packet)
                    .map_err(|e| CapError::Decode(format!("A2DP AAC decode: {e}")))?;
                convert_buf(&buf)
            }
            Err(e) => Err(CapError::Decode(format!("A2DP AAC decode: {e}"))),
        }
    }
}

struct PcmOutput {
    cfg: Arc<Config>,
    pulse: Option<PulseSimple>,
    spec: Option<PcmSpec>,
    buffering: PulseBufferConfig,
    /// Assistant sets this while its answer is being spoken. We keep writing
    /// real PCM frames to Pulse (so the stream and A2DP link stay healthy) but
    /// replace the samples with silence — a local mute, not a disconnect.
    duck: Arc<AtomicBool>,
}

impl PcmOutput {
    fn new(cfg: Arc<Config>, duck: Arc<AtomicBool>) -> Self {
        // ADJUST_LATENCY is set by pa_simple: tlength is the total sink+stream
        // target. Config defaults (160/80/40 ms) were verified on device
        // 2026-11-23 (99-147 ms buffer, no underruns with BT keyboard/mouse).
        let buffering = PulseBufferConfig {
            tlength_ms: cfg.a2dp_pa_tlength_ms,
            prebuf_ms: cfg.a2dp_pa_prebuf_ms,
            minreq_ms: cfg.a2dp_pa_minreq_ms,
        };
        PcmOutput {
            cfg,
            pulse: None,
            spec: None,
            duck,
            buffering,
        }
    }

    fn write(&mut self, chunk: &PcmChunk) -> CapResult<()> {
        if chunk.data.is_empty() {
            return Ok(());
        }
        if self.pulse.is_none() || self.spec != Some(chunk.spec) {
            let stream = PulseSimple::open_with_buffering(
                &self.cfg,
                chunk.spec,
                "capsula-a2dp-aac",
                Some(self.buffering),
            )?;
            tracing::info!(
                rate = chunk.spec.rate,
                channels = chunk.spec.channels,
                tlength_ms = self.buffering.tlength_ms,
                prebuf_ms = self.buffering.prebuf_ms,
                minreq_ms = self.buffering.minreq_ms,
                "A2DP AAC PulseAudio stream opened"
            );
            self.pulse = Some(stream);
            self.spec = Some(chunk.spec);
        }
        if self.duck.load(Ordering::Relaxed) {
            let muted = PcmChunk {
                spec: chunk.spec,
                data: vec![0i16; chunk.data.len()],
            };
            return self
                .pulse
                .as_ref()
                .expect("just opened")
                .write_chunk(&muted);
        }
        self.pulse.as_ref().expect("just opened").write_chunk(chunk)
    }
}

fn silence(spec: PcmSpec, frames: usize) -> PcmChunk {
    PcmChunk {
        spec,
        data: vec![0i16; frames * spec.channels as usize],
    }
}

pub struct A2dpWorkerArgs {
    pub cfg: Arc<Config>,
    pub transport_path: String,
    pub fd: OwnedFd,
    pub read_mtu: u16,
    pub stop: Arc<AtomicBool>,
    /// Shared local mute for the assistant answer.
    pub duck: Arc<AtomicBool>,
}

/// Blocking transport worker. Called via `tokio::task::spawn_blocking`.
pub fn run_worker(args: A2dpWorkerArgs) -> CapResult<()> {
    let A2dpWorkerArgs {
        cfg,
        transport_path,
        fd,
        read_mtu,
        stop,
        duck,
    } = args;
    let raw_fd = fd.as_raw_fd();
    let mut buffer = vec![0u8; (read_mtu as usize).clamp(4096, 65536)];
    let mut depay = RtpDepay::new();
    let mut latm = LatmParser::default();
    let mut latm_buf: Vec<u8> = Vec::with_capacity(16 * 1024);
    let mut decoder: Option<AacDecoder> = None;
    let mut output = PcmOutput::new(cfg, duck);
    let mut last_log = Instant::now();
    let mut packets = 0u64;
    let mut units = 0u64;
    let mut decode_errors = 0u64;

    tracing::info!(transport = %transport_path, mtu = read_mtu, "A2DP AAC worker started");
    loop {
        if stop.load(Ordering::Relaxed) {
            break;
        }
        let mut pfd = libc::pollfd {
            fd: raw_fd,
            events: libc::POLLIN,
            revents: 0,
        };
        let rc = unsafe { libc::poll(&mut pfd, 1, 250) };
        if rc < 0 {
            let err = std::io::Error::last_os_error();
            if err.kind() == std::io::ErrorKind::Interrupted {
                continue;
            }
            return Err(CapError::other(format!("A2DP fd poll: {err}")));
        }
        if rc == 0 || stop.load(Ordering::Relaxed) {
            continue;
        }
        // A transport hangup is delivered in `revents`, not as a failed poll.
        // Read it explicitly instead of waiting for a confused `read()`.
        if pfd.revents & (libc::POLLERR | libc::POLLHUP | libc::POLLNVAL) != 0 {
            return Err(CapError::other(format!(
                "A2DP fd poll revents={:#x}",
                pfd.revents
            )));
        }
        if pfd.revents & libc::POLLIN == 0 {
            continue;
        }
        let n = unsafe { libc::read(raw_fd, buffer.as_mut_ptr().cast(), buffer.len()) };
        if n == 0 {
            break;
        }
        if n < 0 {
            let err = std::io::Error::last_os_error();
            if matches!(
                err.kind(),
                std::io::ErrorKind::WouldBlock | std::io::ErrorKind::Interrupted
            ) {
                continue;
            }
            return Err(CapError::other(format!("A2DP fd read: {err}")));
        }
        let packet = &buffer[..n as usize];
        let missing = depay.push(packet);
        packets += 1;

        if missing > 0 && !latm_buf.is_empty() {
            latm_buf.clear();
        }
        latm_buf.extend_from_slice(&depay.take_stream());
        let (new_units, consumed) = latm.parse(&latm_buf);
        latm_buf.drain(..consumed);

        for au in new_units {
            depay.set_sample_rate(au.asc.sample_rate);
            if decoder.as_ref().is_none_or(|d| d.asc != au.asc) {
                match AacDecoder::new(&au.asc) {
                    Ok(d) => decoder = Some(d),
                    Err(e) => {
                        decode_errors += 1;
                        if decode_errors == 1 {
                            tracing::warn!(error = %e, "AAC decoder init failed");
                        }
                        continue;
                    }
                }
            }
            let chunk = match decoder.as_mut().expect("decoder ready").decode(&au) {
                Ok(c) => c,
                Err(e) => {
                    decode_errors += 1;
                    if decode_errors <= 3 || decode_errors % 100 == 0 {
                        tracing::warn!(error = %e, "AAC frame decode failed");
                    }
                    continue;
                }
            };
            if missing > 0 {
                let fill = silence(chunk.spec, missing * 1024);
                output.write(&fill)?;
            }
            output.write(&chunk)?;
            units += 1;
        }

        if last_log.elapsed() >= Duration::from_secs(5) {
            tracing::info!(packets, units, decode_errors, "A2DP AAC stream progress");
            last_log = Instant::now();
        }
    }
    tracing::info!(transport = %transport_path, packets, units, decode_errors,
        "A2DP AAC worker stopped");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn capabilities_are_six_bytes_aac_lc() {
        let c = aac_capabilities(240);
        assert_eq!(c.len(), 6);
        assert_eq!(
            c[0],
            AAC_OBJECT_TYPE_MPEG4_AAC_LC | AAC_OBJECT_TYPE_MPEG2_AAC_LC
        );
        assert_eq!(aac_frequency(&c), AAC_FREQ_44100 | AAC_FREQ_48000);
        assert_eq!(aac_channels(&c), AAC_CHANNELS_MONO | AAC_CHANNELS_STEREO);
        assert!(aac_vbr(&c));
        assert_eq!(aac_bitrate(&c), 240_000);
        assert_eq!(aac_bitrate(&aac_capabilities(0)), 0);
    }

    #[test]
    fn select_configuration_keeps_our_own_caps() {
        let caps = aac_capabilities(240);
        assert_eq!(select_configuration(&caps, 240), caps.to_vec());
    }

    #[test]
    fn select_configuration_accepts_mpeg2_only_source() {
        // Laptop/Windows A2DP source advertises only MPEG-2 AAC-LC (0x80),
        // 44.1 kHz, stereo, VBR with a 256 kbit/s ceiling. Our configured
        // ceiling is lower, so the selected configuration uses 240 kbit/s.
        let peer = [0x80, 0x01, 0x04, 0x83, 0xe8];
        assert_eq!(
            select_configuration(&peer, 240),
            vec![0x80, 0x01, 0x04, 0x83, 0xa9, 0x80]
        );
    }

    #[test]
    fn select_configuration_respects_lower_peer_bitrate() {
        // Sources that advertise a lower rate (128 kbit/s here) keep it.
        let peer = [0xc0, 0x01, 0x04, 0x81, 0xf4, 0x00];
        assert_eq!(select_configuration(&peer, 240), peer.to_vec());
    }

    #[test]
    fn select_configuration_fills_unknown_bitrate() {
        // A zero bit-rate field means "unknown", not an unlimited ceiling.
        let peer = [0xc0, 0x01, 0x04, 0x80, 0x00, 0x00];
        assert_eq!(
            select_configuration(&peer, 240),
            vec![0xc0, 0x01, 0x04, 0x83, 0xa9, 0x80]
        );
        assert_eq!(select_configuration(&peer, 0), peer.to_vec());
    }

    #[test]
    fn need_more_is_typed_not_textual() {
        assert!(need_more(&need_more_err("anything")));
        // A real error that merely mentions "underflow" must not be treated
        // as "wait for the next packet" after a wording change.
        assert!(!need_more(&decode_err("bitstream underflow")));
        assert!(!need_more(&CapError::other("underflow")));
    }

    #[test]
    fn bit_reader_is_msb_first() {
        let r = BitReader::new(&[0b1011_0010, 0b1100_0000]);
        // Avoid moving the reader: read_bits takes &mut self.
        let mut r = r;
        assert_eq!(r.read_bits(3).unwrap(), 0b101);
        assert!(r.read_bit().unwrap());
        assert_eq!(r.read_bits(4).unwrap(), 0b0010);
        assert_eq!(r.read_bits(4).unwrap(), 0b1100);
    }

    #[test]
    fn bit_writer_round_trips_asc() {
        let mut w = BitWriter::default();
        w.put(2, 5);
        w.put(4, 4); // 44.1 kHz
        w.put(2, 4); // stereo
        w.put(0, 3);
        let bytes = w.finish();
        assert_eq!(bytes.len(), 2);
        let mut r = BitReader::new(&bytes);
        assert_eq!(read_audio_object_type(&mut r).unwrap(), 2);
        assert_eq!(r.read_bits(4).unwrap(), 4);
        assert_eq!(r.read_bits(4).unwrap(), 2);
        assert!(!r.read_bit().unwrap());
        assert!(!r.read_bit().unwrap());
        assert!(!r.read_bit().unwrap());
    }

    fn put_latm_value(w: &mut BitWriter, value: u32) {
        if value < 256 {
            w.put(0, 2); // one byte
            w.put(value, 8);
        } else {
            w.put(1, 2); // two bytes
            w.put(value >> 8, 8);
            w.put(value & 0xff, 8);
        }
    }

    /// Build a raw `AudioMuxElement` like FDK-AAC with `TT_MP4_LATM_MCP1`.
    fn latm_frame(
        au: &[u8],
        sample_rate_index: u32,
        channel_config: u32,
        version: u32,
        use_same: bool,
    ) -> Vec<u8> {
        let mut bits = BitWriter::default();
        if use_same {
            bits.put(1, 1);
        } else {
            bits.put(0, 1); // useSameStreamMux
            bits.put(version, 1); // audioMuxVersion
            if version == 1 {
                bits.put(0, 1); // audioMuxVersionA
                put_latm_value(&mut bits, 255); // taraBufferFullness
            }
            bits.put(1, 1); // allStreamsSameTimeFraming
            bits.put(0, 6); // numSubFrames
            bits.put(0, 4); // numProgram
            bits.put(0, 3); // numLayer
            if version == 1 {
                put_latm_value(&mut bits, 22); // ascLen (FDK pads the ASC)
            }
            bits.put(2, 5); // audioObjectType AAC-LC
            bits.put(sample_rate_index, 4);
            bits.put(channel_config, 4);
            bits.put(0, 3); // GA config: 1024 frames, no core, no extension
            if version == 1 {
                bits.put(0, 6); // remaining bits of the 22-bit ASC
            }
            bits.put(0, 3); // frameLengthType 0
            bits.put(0xc0, 8); // latmBufferFullness
            bits.put(0, 1); // otherDataPresent
            bits.put(0, 1); // crcCheckPresent
        }
        let mut left = au.len();
        while left >= 255 {
            bits.put(255, 8);
            left -= 255;
        }
        bits.put(left as u32, 8); // PayloadLengthInfo
        for byte in au {
            bits.put(*byte as u32, 8);
        }
        bits.finish()
    }

    #[test]
    fn latm_parser_extracts_asc_and_access_unit() {
        let au = [0x21, 0x10, 0x05, 0x60, 0xdc, 0x01, 0x40];
        // The laptop source uses audioMuxVersion 1 with in-band StreamMuxConfig
        // on every AAC frame.
        let frame = latm_frame(&au, 4, 2, 1, false); // 44.1 kHz stereo
        let mut parser = LatmParser::default();
        let (units, consumed) = parser.parse(&frame);
        assert_eq!(consumed, frame.len());
        assert_eq!(units.len(), 1);
        assert_eq!(units[0].data, au);
        assert_eq!(units[0].asc.sample_rate, 44100);
        assert_eq!(units[0].asc.channels, 2);
        assert_eq!(units[0].asc.bytes.len(), 2);
    }

    #[test]
    fn latm_parser_supports_audio_mux_version_zero() {
        let au = [0x21, 0x10, 0x05];
        let frame = latm_frame(&au, 3, 1, 0, false); // 48 kHz mono
        let mut parser = LatmParser::default();
        let (units, consumed) = parser.parse(&frame);
        assert_eq!(consumed, frame.len());
        assert_eq!(units.len(), 1);
        assert_eq!(units[0].asc.sample_rate, 48000);
        assert_eq!(units[0].asc.channels, 1);
    }

    #[test]
    fn latm_parser_parses_real_capture_header() {
        // First full frame captured from olivine after the capability fix:
        // 9-byte StreamMuxConfig + 3-byte PayloadLengthInfo (0xff 0xff 0x5c)
        // + 602 bytes of AAC access unit.
        let mut frame = vec![0x47, 0xfc, 0x00, 0x00, 0xb0, 0x90, 0x80, 0x03, 0x00];
        frame.extend_from_slice(&[0xff, 0xff, 0x5c]);
        frame.extend(vec![0x5a; 602]);
        let mut parser = LatmParser::default();
        let (units, consumed) = parser.parse(&frame);
        assert_eq!(units.len(), 1);
        assert_eq!(consumed, frame.len());
        assert_eq!(units[0].data.len(), 602);
        assert_eq!(units[0].asc.sample_rate, 44100);
        assert_eq!(units[0].asc.channels, 2);
    }

    #[test]
    fn latm_parser_keeps_partial_frame() {
        let au = [0x21, 0x10, 0x05, 0x60];
        let frame = latm_frame(&au, 3, 2, 1, false); // 48 kHz stereo
        let cut = frame.len() - 2;
        let mut parser = LatmParser::default();
        let (units, consumed) = parser.parse(&frame[..cut]);
        assert!(units.is_empty());
        assert_eq!(consumed, 0);
        let (units, consumed) = parser.parse(&frame);
        assert_eq!(consumed, frame.len());
        assert_eq!(units.len(), 1);
        assert_eq!(units[0].asc.sample_rate, 48000);
    }

    #[test]
    fn rtp_depay_concatenates_fragments() {
        let mut depay = RtpDepay::new();
        let mut packet = vec![0u8; 12];
        packet[0] = 0x80;
        packet[1] = 0x60; // payload type 96
        packet[2..4].copy_from_slice(&1u16.to_be_bytes());
        packet[4..8].copy_from_slice(&1000u32.to_be_bytes());
        packet.extend_from_slice(&[0x47, 0xfc]); // no A2DP media header
        assert_eq!(depay.push(&packet), 0);
        packet[2..4].copy_from_slice(&2u16.to_be_bytes());
        packet.truncate(12);
        packet.extend_from_slice(&[0x03, 0xaa, 0xbb]);
        assert_eq!(depay.push(&packet), 0);
        assert_eq!(depay.take_stream(), vec![0x47, 0xfc, 0x03, 0xaa, 0xbb]);
    }

    #[test]
    fn rtp_depay_detects_sequence_gap() {
        let mut depay = RtpDepay::new();
        let mut packet = vec![0u8; 13];
        packet[0] = 0x80;
        packet[1] = 0x60;
        packet[12] = 0x00;
        packet[4..8].copy_from_slice(&1000u32.to_be_bytes());
        depay.push(&packet);
        packet[2..4].copy_from_slice(&3u16.to_be_bytes());
        packet[4..8].copy_from_slice(&5980u32.to_be_bytes()); // +2 AUs at 48 kHz
        assert_eq!(depay.push(&packet), 2);
    }
}
