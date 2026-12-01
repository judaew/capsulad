//! Touch subsystem (spec 11): discovery, transform, session-based gesture
//! recognition and the microphone switch.
//!
//! Submodules are implementation details. Callers use the re-exports below.

pub(crate) mod contact;
pub(crate) mod device;
pub(crate) mod discovery;
pub(crate) mod gestures;
pub(crate) mod mic;
pub(crate) mod session;
pub mod source;
pub(crate) mod transform;

pub use contact::{
    ABS_MT_POSITION_X, ABS_MT_POSITION_Y, ABS_MT_TRACKING_ID, BTN_TOUCH, EV_ABS, EV_KEY, EV_SW,
    EV_SYN, RawEvent, SW_MICROPHONE_INSERT, SYN_REPORT,
};
pub use device::{TouchPipeline, TouchStreamEvent};
pub use discovery::{DeviceKind, FoundDevice, discover};
pub use gestures::{Direction, Gesture, GestureConfig, RotateDir, RotatePhase};
pub use mic::{MicState, MicSwitchEvent, MicTracker};
pub use session::SessionTracker;
pub use source::{GESTURE_BROADCAST_CAPACITY, GestureSource};
pub use transform::{Axes, transform_xy};

/// Raw-event helpers shared by `touchctl --file` tests.
///
/// Hidden from the public documentation: they are test/tool plumbing, not a
/// stable device API.
#[doc(hidden)]
pub mod testing {
    pub use super::device::feed_raw_events;
}
