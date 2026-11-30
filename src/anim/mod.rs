//! Stock LED animation subsystem (spec 10).

pub mod model;
pub mod parser;
pub mod player;
pub mod timeline;
pub use model::{Animation, Frame, Schema};
pub use player::{PlaybackEvent, play_blocking};
pub use timeline::seek_index;
