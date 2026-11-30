//! Stock LED animation subsystem (spec 10).
//!
//! Submodules are implementation details. Callers use the re-exports below.

pub(crate) mod model;
pub(crate) mod parser;
pub(crate) mod player;
pub(crate) mod timeline;

pub use model::{Animation, Frame, Schema};
pub use parser::{parse_file, parse_json};
pub use player::{CancelToken, PlaybackEvent, play_blocking, play_sync};
pub use timeline::{frame_at, seek_index};
