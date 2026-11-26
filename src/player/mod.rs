//! Player subsystem (spec 13): two independent lanes — `SoundsLane` (FIFO of
//! short UI sounds) and `MusicLane` (local music queue). PulseAudio is the
//! shared mix point; neither lane can stop the other (spec 13.3).

pub mod commands;
pub mod music;
pub mod sounds;

pub use commands::{MusicCommand, SoundCommand, SoundRequest};
pub use music::{MusicLaneHandle, MusicStatus};
pub use sounds::{SoundsLaneControl, SoundsLaneHandle};
