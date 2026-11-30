//! Typed errors for the whole `capsula` library (spec 5.4).

use thiserror::Error;

pub type CapResult<T> = Result<T, CapError>;

#[derive(Debug, Error)]
#[non_exhaustive]
pub enum CapError {
    #[error("io: {0}")]
    Io(#[from] std::io::Error),

    #[error("config: {0}")]
    Config(String),

    #[error("invalid asset '{0}': {1}")]
    InvalidAsset(String, String),

    #[error("sysfs LED: {0}")]
    Led(String),

    #[error("ambient light sensor: {0}")]
    AmbientLight(String),

    #[error("audio decode: {0}")]
    Decode(String),

    /// Bit-reader ran out of bytes: the current LATM element is incomplete,
    /// not corrupt. The caller keeps those bytes for the next RTP packet.
    #[error("audio decode: incomplete frame: {0}")]
    NeedMore(String),

    #[error("audio decode: unsupported channel layout ({0} channels)")]
    UnsupportedChannelLayout(usize),

    #[error("pulseaudio: {0}")]
    Pulse(String),

    #[error("pulseaudio backend unavailable: {0}")]
    PulseUnavailable(String),

    // `Sbc` variant removed (2026-11-22): capsula ships no SBC codec. RTP
    // parsing errors are reported as `Decode` from the AAC data plane.
    #[error("evdev: {0}")]
    Evdev(String),

    #[error("bluetooth/dbus: {0}")]
    Bluez(String),

    #[error("dbus proxy error: {0}")]
    Zbus(#[from] zbus::Error),

    #[error("dlopen: {0}")]
    Dlopen(String),

    #[error("{0}")]
    Other(String),
}

impl CapError {
    pub fn other(e: impl std::fmt::Display) -> Self {
        CapError::Other(e.to_string())
    }
}

impl From<serde_json::Error> for CapError {
    fn from(e: serde_json::Error) -> Self {
        CapError::Other(format!("json: {e}"))
    }
}
