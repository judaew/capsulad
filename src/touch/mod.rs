//! Touch subsystem (spec 11): discovery, transform, session-based gesture
//! recognition and the microphone switch.

pub mod contact;
pub mod device;
pub mod discovery;
pub mod gestures;
pub mod mic;
pub mod session;
pub mod transform;

pub use gestures::{Direction, Gesture, GestureConfig, RotateDir, RotatePhase};
pub use mic::MicTracker;
pub use session::SessionTracker;
pub use transform::{transform_xy, Axes};
