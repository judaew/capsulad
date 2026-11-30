//! Daemon orchestration (spec 16): event bus, behavior table, LED ownership,
//! volume math.

pub(crate) mod actions;
pub(crate) mod event;
pub(crate) mod led_manager;
pub(crate) mod orchestrator;

pub use event::DaemonEvent;
pub use led_manager::{LedManager, LedOwner};
