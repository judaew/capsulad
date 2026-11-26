//! Adapter lifecycle and power policy (spec 14.2/14.4):
//! - `Powered` is turned on automatically (`CAPSULA_BT_AUTO_POWER=1`) and is
//!   NEVER turned off by pairing timeouts;
//! - pairing window saves and restores `Pairable`/`Discoverable`.

use crate::bluetooth::dbus::Adapter1Proxy;
use crate::config::Config;

/// Saved pre-pairing discoverability state (restored on window close).
#[derive(Debug, Clone, Copy)]
pub struct AdapterSavedVisibility {
    pub pairable: bool,
    pub discoverable: bool,
}

#[derive(Debug, Clone, Default)]
pub struct AdapterState {
    pub path: String,
    pub address: String,
    pub powered: bool,
    pub pairable: bool,
    pub discoverable: bool,
}

pub struct Adapter {
    conn: std::sync::Arc<zbus::Connection>,
    path: String,
}

impl Adapter {
    async fn proxy(&self) -> zbus::Result<Adapter1Proxy<'static>> {
        Adapter1Proxy::builder(&self.conn)
            .path(self.path.clone())
            .cache_properties(zbus::proxy::CacheProperties::No)
            .build()
            .await
    }

    /// Bind to an adapter object path discovered via ObjectManager.
    pub fn new(conn: std::sync::Arc<zbus::Connection>, path: &str) -> Adapter {
        Adapter {
            conn,
            path: path.to_string(),
        }
    }

    pub async fn read_state(&self) -> zbus::Result<AdapterState> {
        let p = self.proxy().await?;
        Ok(AdapterState {
            path: p.inner().path().to_string(),
            address: p.address().await.unwrap_or_default(),
            powered: p.powered().await.unwrap_or(false),
            pairable: p.pairable().await.unwrap_or(false),
            discoverable: p.discoverable().await.unwrap_or(false),
        })
    }

    pub async fn powered(&self) -> zbus::Result<bool> {
        self.proxy().await?.powered().await
    }

    /// Turn the adapter on at startup so paired devices can reconnect
    /// (spec 14.2 step 4). Never called on pairing timeout.
    pub async fn ensure_powered(&self, cfg: &Config) -> zbus::Result<bool> {
        let cur = self.proxy().await?.powered().await.unwrap_or(false);
        if cur {
            return Ok(true);
        }
        if cfg.bt_auto_power {
            match self.proxy().await?.set_powered(true).await {
                Ok(_) => {
                    tracing::info!("adapter powered on (BT_AUTO_POWER)");
                    return Ok(true);
                }
                Err(e) => {
                    tracing::warn!(error = %e, "cannot power adapter on");
                    return Ok(false);
                }
            }
        }
        Ok(cur)
    }

    /// `capbt off` — the only path that turns Power off (spec 14.2).
    pub async fn set_powered(&self, on: bool) -> zbus::Result<()> {
        self.proxy().await?.set_powered(on).await
    }

    /// Open the pairing window: save state, ensure powered, set
    /// Pairable+Discoverable. Returns the saved state for restore.
    pub async fn pairing_window_open(&self) -> zbus::Result<AdapterSavedVisibility> {
        let saved = AdapterSavedVisibility {
            pairable: self.proxy().await?.pairable().await.unwrap_or(false),
            discoverable: self.proxy().await?.discoverable().await.unwrap_or(false),
        };
        self.proxy().await?.set_pairable(true).await?;
        self.proxy().await?.set_discoverable(true).await?;
        tracing::info!(
            pairable_before = saved.pairable,
            discoverable_before = saved.discoverable,
            "pairing window opened"
        );
        Ok(saved)
    }

    /// Close the pairing window: restore the saved visibility; **Powered is
    /// left untouched** (spec 14.4).
    pub async fn pairing_window_close(
        &self,
        saved: Option<AdapterSavedVisibility>,
    ) -> zbus::Result<()> {
        let (pairable, discoverable) = match saved {
            Some(s) => (s.pairable, s.discoverable),
            None => (false, false),
        };
        self.proxy().await?.set_pairable(pairable).await?;
        self.proxy().await?.set_discoverable(discoverable).await?;
        tracing::info!(
            pairable,
            discoverable,
            "pairing window closed; Powered untouched"
        );
        Ok(())
    }

    /// Start discovery (adapter must be powered — spec 14.8).
    pub async fn start_discovery(&self) -> zbus::Result<()> {
        if !self.proxy().await?.powered().await.unwrap_or(false) {
            self.proxy().await?.set_powered(true).await?;
        }
        self.proxy().await?.start_discovery().await
    }

    pub async fn stop_discovery(&self) -> zbus::Result<()> {
        // BlueZ returns InProgress errors if not discovering; tolerate.
        match self.proxy().await?.stop_discovery().await {
            Ok(()) => Ok(()),
            Err(e) => {
                tracing::debug!(error = %e, "StopDiscovery (tolerated)");
                Ok(())
            }
        }
    }

    pub async fn set_discoverable(&self, on: bool) -> zbus::Result<()> {
        self.proxy().await?.set_discoverable(on).await
    }
}

/// Adapter path lookup via ObjectManager (no hardcoded hci0, spec 14.2).
pub async fn find_adapter_path(conn: &zbus::Connection) -> zbus::Result<Option<String>> {
    use zbus::fdo::ObjectManagerProxy;
    let om = ObjectManagerProxy::builder(conn)
        .destination("org.bluez")
        .path("/")
        .build()
        .await?;
    let objects = om.get_managed_objects().await?;
    for (path, interfaces) in objects {
        if interfaces.contains_key("org.bluez.Adapter1") {
            return Ok(Some(path.as_str().to_string()));
        }
    }
    Ok(None)
}
