//! Daemon events (spec 16): the single event bus consumed by the
//! orchestrator.

use crate::audio::airplay::AirplayEvent;
use crate::bluetooth::BtEvent;
use crate::daemon::led_manager::LedNotify;
use crate::touch::mic::MicSwitchEvent;
use crate::touch::Gesture;

#[derive(Debug, Clone, PartialEq)]
pub enum DaemonEvent {
    Gesture(Gesture),
    MicSwitch(MicSwitchEvent),
    Bluetooth(BtEvent),
    Airplay(AirplayEvent),
    Led(LedNotify),
    /// Rotate gesture ended: apply the final volume + schedule LED off.
    RotateEnd,
    /// Input thread lost its device (reconnect handled by touch module).
    InputLost(String),
    /// openWakeWord classifier fired; uses the same assistant flow as a
    /// `long_press`.
    WakeWord,
}

impl From<Gesture> for DaemonEvent {
    fn from(g: Gesture) -> Self {
        DaemonEvent::Gesture(g)
    }
}

impl From<MicSwitchEvent> for DaemonEvent {
    fn from(m: MicSwitchEvent) -> Self {
        DaemonEvent::MicSwitch(m)
    }
}

impl From<BtEvent> for DaemonEvent {
    fn from(b: BtEvent) -> Self {
        DaemonEvent::Bluetooth(b)
    }
}

impl From<AirplayEvent> for DaemonEvent {
    fn from(a: AirplayEvent) -> Self {
        DaemonEvent::Airplay(a)
    }
}

impl From<LedNotify> for DaemonEvent {
    fn from(l: LedNotify) -> Self {
        DaemonEvent::Led(l)
    }
}
