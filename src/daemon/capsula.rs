//! `Capsula`: aggregate of in-crate stack handles + `EventBus`.
//! Monolith stays single-process; no custom IPC. Extended functionality builds
//! on top of this API rather than editing stacks. no `Extension` required.

use std::sync::Arc;

use tokio::sync::broadcast;

use crate::bluetooth::BtHandle;
use crate::daemon::event::DaemonEvent;
use crate::daemon::volume::VolumeController;
use crate::led::{LedManager, Leds};
use crate::player::{MusicHandle, RadioHandle, SoundsLaneControl};
use crate::touch::GestureSource;

pub const EVENT_BUS_CAPACITY: usize = 128;

/// `DaemonEvent` broadcast fan-out. Core orchestrator is not privileged.
#[derive(Clone, Debug)]
pub struct EventBus {
    tx: broadcast::Sender<DaemonEvent>,
}

impl EventBus {
    pub fn new() -> Self {
        Self::with_capacity(EVENT_BUS_CAPACITY)
    }

    pub fn with_capacity(capacity: usize) -> Self {
        let (tx, _rx) = broadcast::channel(capacity.max(1));
        EventBus { tx }
    }

    pub fn subscribe(&self) -> broadcast::Receiver<DaemonEvent> {
        self.tx.subscribe()
    }

    pub fn emit(&self, ev: DaemonEvent) -> Result<usize, broadcast::error::SendError<DaemonEvent>> {
        self.tx.send(ev).or(Ok(0))
    }

    pub fn receiver_count(&self) -> usize {
        self.tx.receiver_count()
    }
}

impl Default for EventBus {
    fn default() -> Self {
        Self::new()
    }
}

/// Aggregate stack API passed to extensions. No raw `mpsc`, no custom IPC.
pub struct Capsula<'a> {
    pub led_manager: Arc<LedManager>,
    pub leds: Arc<Leds>,
    pub sounds: Option<SoundsLaneControl>,
    pub music: Option<MusicHandle>,
    pub radio: Option<&'a RadioHandle>,
    pub bt: Option<BtHandle>,
    pub gestures: GestureSource,
    pub volume: &'a VolumeController,
    pub events: EventBus,
}

impl<'a> Capsula<'a> {
    pub fn subscribe(&self) -> broadcast::Receiver<DaemonEvent> {
        self.events.subscribe()
    }

    pub fn emit(&self, ev: DaemonEvent) -> Result<usize, broadcast::error::SendError<DaemonEvent>> {
        self.events.emit(ev)
    }
}
