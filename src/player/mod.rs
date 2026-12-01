//! Player subsystem (spec 13): `SoundsLane` (FIFO of short UI sounds),
//! `MusicLane` (local music queue) and `RadioLane` (Jazz Groove streams).
//! PulseAudio is the shared mix point. An explicit voice command to play
//! radio stops the other music sources; otherwise the lanes are independent
//! (spec 13.3).

pub(crate) mod commands;
pub(crate) mod music;
pub(crate) mod radio;
pub(crate) mod sounds;

pub use commands::{MusicCommand, RadioChannel, RadioCommand, SoundCommand, SoundRequest};
pub use music::{MusicHandle, MusicLaneHandle, MusicStatus, MusicStatusProbe};
pub use radio::RadioHandle;
pub use sounds::{SoundsLaneControl, SoundsLaneHandle};
