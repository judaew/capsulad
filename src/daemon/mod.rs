//! Daemon orchestration (spec 16): event bus, behavior table, LED ownership,
//! volume math.

pub mod actions;
pub mod event;
pub mod led_manager;
pub mod orchestrator;

pub use event::DaemonEvent;
pub use led_manager::{LedManager, LedOwner};
