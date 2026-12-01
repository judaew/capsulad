//! Daemon events (spec 16): `mpsc` into orchestrator plus `EventBus`
//! `tokio::sync::broadcast` fan-out for extensions; core is not privileged.

use crate::audio::airplay::AirplayEvent;
use crate::bluetooth::BtEvent;
use crate::daemon::led_manager::LedNotify;
use crate::touch::Gesture;
use crate::touch::mic::MicSwitchEvent;

#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub enum DaemonEvent {
    Gesture(Gesture),
    MicSwitch(MicSwitchEvent),
    Bluetooth(BtEvent),
    Airplay(AirplayEvent),
    Led(LedNotify),
    /// Rotate gesture ended: apply the final volume + schedule LED off.
    /// Input thread lost its device (reconnect handled by touch module).
    InputLost(String),
    /// Wake word detected; uses the same assistant flow as long_press.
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
