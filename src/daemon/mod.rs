//! Daemon orchestration (spec 16): event bus, `GestureRouter`, LED ownership, `VolumeController`,
//! `Capsula`, `EventBus`. no custom IPC; no `Extension`.

pub(crate) mod actions;
pub mod capsula;
pub(crate) mod event;
pub mod gesture_router;
pub(crate) mod led_manager;
pub mod orchestrator;
pub mod volume;

pub use capsula::{Capsula, EVENT_BUS_CAPACITY, EventBus};
pub use event::DaemonEvent;
pub use gesture_router::{
    AnimEffect, GestureEffects, GesturePattern, GestureRouter, MediaEffect, PairingEffect,
    RotateEffect,
};
pub use led_manager::{LedManager, LedNotify, LedOwner, LedPriority, OwnerId};
pub use orchestrator::Orchestrator;
pub use volume::VolumeController;
