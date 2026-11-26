//! LED subsystem (spec 9): physical sysfs channels, logical 13-RGB-group view,
//! gamma, render helpers and the BH1750 ambient light sensor (diagnostics only).

pub mod als;
pub mod device;
pub mod gamma;
pub mod mapping;
pub mod render;

pub use als::AmbientLight;
pub use device::Leds;
pub use mapping::LedMap;

/// Logical RGB group color: `[R, G, B]`, components 0..255 (spec 9.2).
pub type Rgb = [u8; 3];

/// Full logical frame: 12 ring segments (0..11) + top indicator (12).
pub type FrameColors = [Rgb; 13];
