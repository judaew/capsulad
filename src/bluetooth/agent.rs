//! org.bluez.Agent1 implementation (spec 14.3): headless Just Works pairing
//! with `NoInputNoOutput`, accepting requests only during the pairing window.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use zbus::object_server::SignalEmitter;
use zbus::ObjectPath;

pub const AGENT_PATH: &str = "/org/capsula/agent";

/// Agent capability for `RegisterAgent`.
pub const AGENT_CAPABILITY: &str = "NoInputNoOutput";

/// Shared pairing-window state: outside the window the agent must NOT
/// auto-accept new pairing requests (spec 14.3).
#[derive(Debug, Default)]
pub struct PairingWindowState {
    open: AtomicBool,
}

impl PairingWindowState {
    pub fn set_open(&self, open: bool) {
        self.open.store(open, Ordering::SeqCst);
    }
    pub fn is_open(&self) -> bool {
        self.open.load(Ordering::SeqCst)
    }
}

pub struct Agent {
    pub window: Arc<PairingWindowState>,
}

#[zbus::interface(name = "org.bluez.Agent1")]
impl Agent {
    fn release(&self) {
        tracing::info!("agent released by bluetoothd");
    }

    fn request_pin_code(&self, _device: zbus::ObjectPath<'_>) -> zbus::fdo::Result<String> {
        if !self.window.is_open() {
            return Err(zbus::fdo::Error::Failed("pairing window closed".into()));
        }
        tracing::info!("RequestPinCode: returning legacy '0000' (Just Works preferred)");
        Ok("0000".into())
    }

    fn request_passkey(&self, _device: zbus::ObjectPath<'_>) -> zbus::fdo::Result<u32> {
        if !self.window.is_open() {
            return Err(zbus::fdo::Error::Failed("pairing window closed".into()));
        }
        tracing::info!("RequestPasskey: returning 0 (legacy path)");
        Ok(0)
    }

    fn display_pin_code(
        &self,
        device: zbus::ObjectPath<'_>,
        pin_code: String,
    ) -> zbus::fdo::Result<()> {
        tracing::info!(device = %device, pin = %pin_code, "DisplayPinCode (log only)");
        Ok(())
    }

    fn display_passkey(
        &self,
        device: zbus::ObjectPath<'_>,
        passkey: u32,
        entered: u16,
    ) -> zbus::fdo::Result<()> {
        tracing::info!(device = %device, passkey, entered, "DisplayPasskey (log only)");
        Ok(())
    }

    /// Just Works: auto-accept while the pairing window is open.
    fn request_confirmation(
        &self,
        device: zbus::ObjectPath<'_>,
        passkey: u32,
    ) -> zbus::fdo::Result<()> {
        if !self.window.is_open() {
            tracing::info!(device = %device, passkey,
                "RequestConfirmation rejected: pairing window closed");
            return Err(zbus::fdo::Error::Failed("pairing window closed".into()));
        }
        tracing::info!(device = %device, passkey, "RequestConfirmation accepted (Just Works window)");
        Ok(())
    }

    fn request_authorization(&self, device: zbus::ObjectPath<'_>) -> zbus::fdo::Result<()> {
        if !self.window.is_open() {
            tracing::info!(device = %device, "RequestAuthorization rejected: window closed");
            return Err(zbus::fdo::Error::Failed("pairing window closed".into()));
        }
        tracing::info!(device = %device, "RequestAuthorization accepted (pairing window)");
        Ok(())
    }

    fn authorize_service(&self, device: zbus::ObjectPath<'_>, uuid: &str) -> zbus::fdo::Result<()> {
        // Service authorization (e.g. A2DP after reconnect) is always allowed:
        // the device is already paired/trusted at that point.
        tracing::debug!(device = %device, uuid, "AuthorizeService allowed");
        Ok(())
    }

    fn cancel(&self) {
        tracing::info!("agent request cancelled by bluetoothd");
    }

    /// D-Bus signal required by the Agent1 interface (never emitted by us).
    #[zbus(signal)]
    async fn authorized(emitter: &SignalEmitter<'_>) -> zbus::Result<()>;
}

/// Register the agent with BlueZ and expose it on the ObjectServer.
pub async fn register(
    conn: &zbus::Connection,
    window: Arc<PairingWindowState>,
) -> zbus::Result<()> {
    let agent = Agent { window };
    conn.object_server()
        .at(ObjectPath::from_static_str(AGENT_PATH)?, agent)
        .await?;
    let manager = crate::bluetooth::dbus::AgentManager1Proxy::builder(conn)
        .build()
        .await?;
    manager
        .register_agent(ObjectPath::from_static_str(AGENT_PATH)?, AGENT_CAPABILITY)
        .await?;
    tracing::info!(
        path = AGENT_PATH,
        capability = AGENT_CAPABILITY,
        "agent registered"
    );
    Ok(())
}

/// Unregister on shutdown.
pub async fn unregister(conn: &zbus::Connection) -> zbus::Result<()> {
    let manager = crate::bluetooth::dbus::AgentManager1Proxy::builder(conn)
        .build()
        .await?;
    manager
        .unregister_agent(ObjectPath::from_static_str(AGENT_PATH)?)
        .await?;
    tracing::info!("agent unregistered");
    Ok(())
}
