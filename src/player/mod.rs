//! Player subsystem (spec 13): `SoundsLane` (FIFO of short UI sounds),
//! `MusicLane` (local music queue) and `RadioLane` (Jazz Groove streams).
//! PulseAudio is the shared mix point. An explicit voice command to play
//! radio stops the other music sources; otherwise the lanes are independent
//! (spec 13.3).

pub mod commands;
pub mod music;
pub mod radio;
pub mod sounds;

pub use commands::{MusicCommand, RadioChannel, RadioCommand, SoundCommand, SoundRequest};
pub use music::{MusicLaneHandle, MusicStatus};
pub use radio::RadioHandle;
pub use sounds::{SoundsLaneControl, SoundsLaneHandle};
