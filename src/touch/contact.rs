//! Raw evdev representation and Linux input-event constants.
//!
//! The runtime pipeline consumes [`RawEvent`] batches directly in
//! [`crate::touch::session::SessionTracker`]; contact-level synthesis was
//! removed because the session recognizer already owns press state,
//! coordinates and frame boundaries.

// Linux event constants (values verified against linux/input-event-codes.h).
pub const EV_SYN: u16 = 0x00;
pub const EV_KEY: u16 = 0x01;
pub const EV_ABS: u16 = 0x03;
pub const EV_SW: u16 = 0x05;
pub const SYN_REPORT: u16 = 0;
pub const ABS_X: u16 = 0x00;
pub const ABS_Y: u16 = 0x01;
pub const BTN_TOUCH: u16 = 0x14a;
pub const ABS_MT_POSITION_X: u16 = 0x35;
pub const ABS_MT_POSITION_Y: u16 = 0x36;
pub const ABS_MT_TRACKING_ID: u16 = 0x39;
pub const SW_MICROPHONE_INSERT: u16 = 0x04;
// Device-verified (2026-11-20): gpio-keys exposes SW bitmap `SW=10`
// (bit 4 -> code 0x04). The previous constant 0x02 was SW_HEADPHONE_INSERT
// and made every mic switch event silently ignored.

/// Minimal raw event representation (device or `--file` playback).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RawEvent {
    pub r#type: u16,
    pub code: u16,
    pub value: i32,
    /// Event timestamp in milliseconds (from the device, not wall clock).
    pub ts_ms: u64,
}
