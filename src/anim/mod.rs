//! Stock LED animation subsystem (spec 10).

pub mod model;
pub mod parser;
pub mod player;
pub mod timeline;
pub use model::{Animation, Frame, Schema};
pub use player::{play_blocking, PlaybackEvent};
pub use timeline::seek_index;
