//! LED subsystem (spec 9): physical sysfs channels, logical 13-RGB-group view,
//! gamma, render helpers and the BH1750 ambient light sensor (diagnostics only).
//!
//! Submodules are implementation details. Callers use the re-exports below.

pub(crate) mod als;
pub(crate) mod color;
pub(crate) mod device;
pub(crate) mod gamma;
pub(crate) mod mapping;
pub(crate) mod render;

pub use als::AmbientLight;
pub use color::{format_color, parse_color};
pub use device::{FrameSink, Leds};
pub use gamma::Gamma;
pub use mapping::{LedMap, PHYSICAL_CHANNELS};
pub use render::WHITE;

// Re-export LED arbitration under the LED stack API. The implementation
// remains in `daemon` for now; no `pub(crate)` leakage for callers.
pub use crate::daemon::{LedManager, LedNotify, LedOwner, LedPriority, OwnerId};

/// Logical RGB group color: `[R, G, B]`, components 0..255 (spec 9.2).
pub type Rgb = [u8; 3];

/// Full logical frame: 12 ring segments (0..11) + top indicator (12).
pub type FrameColors = [Rgb; 13];
