//! zbus proxies for BlueZ interfaces (spec 14.1). All D-Bus goes through
//! zbus; libdbus is never linked.
//!
//! Since 2026-11-23 capsulad owns the A2DP AAC sink endpoint: `Media1` is
//! used to register it, and `MediaTransport1::TryAcquire` gives us the RTP fd.
//! The same `UUID` reads still gate the A2dpActive mirror, and AVRCP volume
//! continues to flow through PropertiesChanged (bluetooth/mod.rs).

use zbus::proxy;

/// org.bluez.Adapter1
#[proxy(
    interface = "org.bluez.Adapter1",
    default_service = "org.bluez",
    default_path = "/org/bluez/hci0"
)]
pub trait Adapter1 {
    fn start_discovery(&self) -> zbus::Result<()>;
    fn stop_discovery(&self) -> zbus::Result<()>;
    #[zbus(property)]
    fn powered(&self) -> zbus::Result<bool>;
    #[zbus(property)]
    fn set_powered(&self, value: bool) -> zbus::Result<()>;
    #[zbus(property)]
    fn pairable(&self) -> zbus::Result<bool>;
    #[zbus(property)]
    fn set_pairable(&self, value: bool) -> zbus::Result<()>;
    #[zbus(property)]
    fn discoverable(&self) -> zbus::Result<bool>;
    #[zbus(property)]
    fn set_discoverable(&self, value: bool) -> zbus::Result<()>;
    #[zbus(property)]
    fn alias(&self) -> zbus::Result<String>;
    #[zbus(property)]
    fn address(&self) -> zbus::Result<String>;
}

/// org.bluez.Device1
#[proxy(interface = "org.bluez.Device1", default_service = "org.bluez")]
pub trait Device1 {
    fn connect(&self) -> zbus::Result<()>;
    fn disconnect(&self) -> zbus::Result<()>;
    fn pair(&self) -> zbus::Result<()>;
    #[zbus(property)]
    fn paired(&self) -> zbus::Result<bool>;
    #[zbus(property)]
    fn trusted(&self) -> zbus::Result<bool>;
    #[zbus(property)]
    fn set_trusted(&self, value: bool) -> zbus::Result<()>;
    #[zbus(property)]
    fn connected(&self) -> zbus::Result<bool>;
    #[zbus(property)]
    fn name(&self) -> zbus::Result<String>;
    #[zbus(property)]
    fn alias(&self) -> zbus::Result<String>;
    #[zbus(property)]
    fn address(&self) -> zbus::Result<String>;
}

/// org.bluez.MediaControl1 (deprecated AVRCP controller API, present in 5.65;
/// docs/architecture.md §5).
#[proxy(interface = "org.bluez.MediaControl1", default_service = "org.bluez")]
pub trait MediaControl1 {
    fn play(&self) -> zbus::Result<()>;
    fn pause(&self) -> zbus::Result<()>;
    fn next(&self) -> zbus::Result<()>;
    fn previous(&self) -> zbus::Result<()>;
    #[zbus(property)]
    fn connected(&self) -> zbus::Result<bool>;
}

/// org.bluez.MediaPlayer1 (remote AVRCP target player object).
#[proxy(interface = "org.bluez.MediaPlayer1", default_service = "org.bluez")]
pub trait MediaPlayer1 {
    fn play(&self) -> zbus::Result<()>;
    fn pause(&self) -> zbus::Result<()>;
    fn next(&self) -> zbus::Result<()>;
    fn previous(&self) -> zbus::Result<()>;
    #[zbus(property)]
    fn status(&self) -> zbus::Result<String>;
}

/// org.bluez.Media1 — used to register our AAC sink endpoint on the adapter.
///
/// BlueZ exposes this interface on the *adapter* object (`/org/bluez/hci0`),
/// not on the root `/org/bluez`. The default path is only a fallback; callers
/// must build the proxy with the discovered adapter path.
#[proxy(
    interface = "org.bluez.Media1",
    default_service = "org.bluez",
    default_path = "/org/bluez/hci0"
)]
pub trait Media1 {
    fn register_endpoint(
        &self,
        endpoint: zbus::ObjectPath<'_>,
        properties: std::collections::HashMap<String, zbus::OwnedVariant>,
    ) -> zbus::Result<()>;
    fn unregister_endpoint(&self, endpoint: zbus::ObjectPath<'_>) -> zbus::Result<()>;
}

/// org.bluez.MediaTransport1 — observer properties plus the fd acquisition
/// methods used by the A2DP AAC worker.
#[proxy(interface = "org.bluez.MediaTransport1", default_service = "org.bluez")]
pub trait MediaTransport1 {
    /// Succeeds only while the transport is `pending`.
    /// This is the method capsulad uses: it never yanks an fd that another
    /// (e.g. PulseAudio) endpoint already acquired.
    fn try_acquire(&self) -> zbus::Result<(zbus::OwnedFd, u16, u16)>;
    fn release(&self) -> zbus::Result<()>;

    #[zbus(property)]
    fn state(&self) -> zbus::Result<String>;
    /// BlueZ names this property `UUID` (all caps). zbus derives the D-Bus
    /// property name from the Rust method name — `uuid` became `Uuid` and
    /// BlueZ answered `InvalidArgs: No such property 'Uuid'`. That single
    /// mismatch silently killed the whole A2DP state mirror: every
    /// transport State PropertiesChanged was received but dropped by the
    /// UUID filter (device report 2026-11-21, log `No such property 'Uuid'`).
    #[zbus(property, name = "UUID")]
    fn uuid(&self) -> zbus::Result<String>;
    /// AVRCP absolute volume (0..127). Writable only by the D-Bus peer that
    /// currently owns the transport fd — capsulad's AAC worker does, so the
    /// rotate gesture can drive the source's volume through this property.
    #[zbus(property)]
    fn volume(&self) -> zbus::Result<u16>;
    #[zbus(property)]
    fn set_volume(&self, value: u16) -> zbus::Result<()>;
}

/// org.bluez.AgentManager1
#[proxy(
    interface = "org.bluez.AgentManager1",
    default_service = "org.bluez",
    default_path = "/org/bluez"
)]
pub trait AgentManager1 {
    fn register_agent(&self, agent: zbus::ObjectPath<'_>, capability: &str) -> zbus::Result<()>;
    fn unregister_agent(&self, agent: zbus::ObjectPath<'_>) -> zbus::Result<()>;
}
