//! A2DP AAC `MediaEndpoint1` exposed by capsulad.
//!
//! Registering this endpoint is what makes the phone negotiate AAC with us
//! instead of PulseAudio's SBC endpoint. BlueZ calls `SelectConfiguration`
//! during discovery and `SetConfiguration` when the stream is set up; the
//! latter gives us the `MediaTransport1` path we then `TryAcquire` in
//! `BluezService`.

use std::collections::HashMap;

use tokio::sync::mpsc;
use zbus::{interface, ObjectPath, OwnedVariant};

use super::dbus::Media1Proxy;
use crate::audio::a2dp::{
    aac_capabilities, select_configuration, A2DP_SINK_UUID, AAC_CODEC_ID, ENDPOINT_PATH,
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EndpointEvent {
    Configured { transport: String },
    Cleared { transport: String },
}

pub struct A2dpEndpoint {
    events: mpsc::UnboundedSender<EndpointEvent>,
    max_bitrate_kbps: u32,
}

impl A2dpEndpoint {
    pub fn new(events: mpsc::UnboundedSender<EndpointEvent>, max_bitrate_kbps: u32) -> Self {
        A2dpEndpoint {
            events,
            max_bitrate_kbps,
        }
    }
}

#[interface(name = "org.bluez.MediaEndpoint1")]
impl A2dpEndpoint {
    #[zbus(property)]
    fn uuid(&self) -> String {
        A2DP_SINK_UUID.to_string()
    }

    #[zbus(property)]
    fn codec(&self) -> u8 {
        AAC_CODEC_ID
    }

    #[zbus(property)]
    fn capabilities(&self) -> Vec<u8> {
        aac_capabilities(self.max_bitrate_kbps).to_vec()
    }

    /// BlueZ asks us to pick a configuration from the peer's capabilities.
    fn select_configuration(&self, capabilities: Vec<u8>) -> zbus::fdo::Result<Vec<u8>> {
        Ok(select_configuration(&capabilities, self.max_bitrate_kbps))
    }

    /// Called when the phone/BlueZ commits a transport to our endpoint. The
    /// actual `TryAcquire` is done by the service task; doing it here would
    /// block the D-Bus method reply while the transport is still `idle`.
    fn set_configuration(
        &self,
        transport: ObjectPath<'_>,
        properties: HashMap<String, OwnedVariant>,
    ) -> zbus::fdo::Result<()> {
        let path = transport.to_string();
        let config = properties
            .get("Configuration")
            .cloned()
            .and_then(|v| Vec::<u8>::try_from(v).ok())
            .unwrap_or_default();
        tracing::info!(
            transport = %path,
            config = ?config,
            "A2DP AAC SetConfiguration"
        );
        let _ = self
            .events
            .send(EndpointEvent::Configured { transport: path });
        Ok(())
    }

    fn clear_configuration(&self, transport: ObjectPath<'_>) -> zbus::fdo::Result<()> {
        let path = transport.to_string();
        tracing::info!(transport = %path, "A2DP AAC ClearConfiguration");
        let _ = self.events.send(EndpointEvent::Cleared { transport: path });
        Ok(())
    }

    fn release(&self) {
        tracing::info!("A2DP AAC endpoint released by BlueZ");
    }
}

/// Attach the endpoint object and register it on the adapter's `Media1`.
///
/// `adapter_path` comes from ObjectManager discovery; BlueZ exposes Media1 on
/// `/org/bluez/hci0`, not on `/org/bluez`.
pub async fn register(
    conn: &zbus::Connection,
    events: mpsc::UnboundedSender<EndpointEvent>,
    adapter_path: &str,
    max_bitrate_kbps: u32,
) -> zbus::Result<()> {
    let path = ObjectPath::from_static_str(ENDPOINT_PATH)?;
    // Expose the interface as well: BlueZ reads UUID/Codec/Capabilities from
    // RegisterEndpoint properties, but exposing them makes introspection and
    // debugging (`busctl introspect`) much easier.
    conn.object_server()
        .at(path.clone(), A2dpEndpoint::new(events, max_bitrate_kbps))
        .await?;

    let media = Media1Proxy::builder(conn)
        .path(adapter_path)
        .build()
        .await?;
    let mut props: HashMap<String, OwnedVariant> = HashMap::new();
    props.insert(
        "UUID".to_string(),
        OwnedVariant::from(zbus::Str::from(A2DP_SINK_UUID)),
    );
    props.insert("Codec".to_string(), OwnedVariant::from(AAC_CODEC_ID));
    let capabilities = aac_capabilities(max_bitrate_kbps);
    props.insert(
        "Capabilities".to_string(),
        OwnedVariant::try_from(zbus::Array::from(&capabilities[..]))?,
    );
    media.register_endpoint(path, props).await?;
    tracing::info!(
        path = ENDPOINT_PATH,
        max_bitrate_kbps,
        "A2DP AAC endpoint registered"
    );
    Ok(())
}

pub async fn unregister(conn: &zbus::Connection, adapter_path: &str) {
    let Ok(path) = ObjectPath::from_static_str(ENDPOINT_PATH) else {
        return;
    };
    let media = Media1Proxy::builder(conn).path(adapter_path).build().await;
    match media {
        Ok(media) => {
            if let Err(e) = media.unregister_endpoint(path.clone()).await {
                tracing::debug!(error = %e, "A2DP endpoint unregister failed");
            }
        }
        Err(e) => tracing::debug!(error = %e, "cannot build Media1 proxy for unregister"),
    }
    let _ = conn.object_server().remove::<A2dpEndpoint, _>(path).await;
}
