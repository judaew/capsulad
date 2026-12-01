//! Bluetooth subsystem (spec 14): the `BluezService` task — one zbus
//! connection, adapter lifecycle, agent registration, device snapshot +
//! signal monitor and AVRCP. On bluetoothd restart or bus loss it
//! re-registers with exponential backoff and never kills the daemon
//! (spec 14.6).
//!
//! Since 2026-11-23 capsulad owns the A2DP **AAC** data plane again, but with
//! a pure-Rust codec: we register a `MediaEndpoint1` (MPEG-2/4 AAC-LC), call
//! `MediaTransport1::TryAcquire` and decode LATM/RTP with Symphonia in
//! `crate::audio::a2dp`. PulseAudio's Bluetooth discovery modules are disabled
//! in `system.pa` so they cannot steal the transport; PA is used only as the
//! PCM playback sink.
//!
//! Everything else stays in the control plane:
//! - device connect/disconnect events (Device1 PropertiesChanged + snapshot);
//! - the pairing window (Agent1, generation-based timers);
//! - AVRCP media commands (MediaControl1/MediaPlayer1) and absolute volume
//!   (MediaTransport1 Volume — the property changes regardless of which
//!   process owns the transport fd);
//! - A2dpActive as an observer event (MediaTransport1 State changes,
//!   UUID-gated to the A2DP sink transport) so the orchestrator can log the
//!   stream lifecycle;
//! - bluetoothd restart detection (NameOwnerChanged) with re-registration.

use std::collections::HashMap;
use std::os::fd::OwnedFd;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use futures_util::StreamExt;
use tokio::sync::oneshot;
use zbus::message::Header;
use zbus::{MatchRule, MessageStream, OwnedVariant};

pub(crate) mod a2dp;
pub(crate) mod adapter;
pub(crate) mod agent;
pub(crate) mod avrcp;
pub(crate) mod dbus;
pub(crate) mod devices;
pub mod handle;

pub use adapter::Adapter;
pub use agent::{AGENT_PATH, Agent, PairingWindowState};
pub use avrcp::{Avrcp, AvrcpCommand};
pub use dbus::{Adapter1Proxy, AgentManager1Proxy, Device1Proxy, MediaTransport1Proxy};
pub use devices::{DeviceInfo, DeviceMap};
pub use handle::BtHandle;

/// A2DP sink UUID — the only MediaTransport1 that carries audio. The AVRCP
/// volume transport shares the MediaTransport1 interface and path pattern
/// (UUID 0000110c) but carries no audio stream.
pub const A2DP_SINK_UUID: &str = "0000110b-0000-1000-8000-00805f9b34fb";

/// How long to keep a pairing window open after an ACL connect arrives.
///
/// BlueZ emits `Device1.Connected: true` **before** authentication finishes.
/// Closing the window on that signal made the agent reject
/// `RequestConfirmation`/`RequestAuthorization`, so pairing failed with
/// `bonding_attempt_complete ... status 0x5` and an immediate disconnect
/// (device report 2026-11-23: `moonstone` reconnecting with a stale link key).
/// Ten seconds covers the whole Just Works handshake; `A2dpConfigured`
/// closes the window earlier once the stream is really up.
pub const PAIRING_CONNECT_GRACE: Duration = Duration::from_secs(10);

/// Upper bound for one `TryAcquire` wait. BlueZ withholds the RTP fd until
/// the source starts playback; waiting forever kept a dead worker registered.
/// After the timeout the worker releases its slot and a later `State=pending`
/// signal re-acquires the transport.
pub const A2DP_ACQUIRE_TIMEOUT: Duration = Duration::from_secs(30);

/// Events forwarded to the daemon orchestrator.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub enum BtEvent {
    DeviceConnected {
        path: String,
        name: String,
    },
    DeviceDisconnected {
        path: String,
        name: String,
    },
    /// The pairing window closed (timeout, connect grace, A2DP setup or an
    /// explicit close); daemon cancels the waiting animation.
    PairingWindowClosed {
        timed_out: bool,
    },
    /// bluetoothd name-owner vanished; re-registration follows.
    BluetoothdLost,
    /// A2DP stream became active/idle. Observer-only: the transport fd and
    /// AAC decode belong to our A2DP worker; we mirror MediaTransport1 State
    /// for logging.
    A2dpActive(bool),
    /// AVRCP absolute volume change from the phone (MediaTransport1 Volume,
    /// scaled to 0..100).
    VolumeChanged {
        pct: u32,
    },
    /// AVRCP media command outcome (daemon falls back to MusicLane on miss).
    AvrcpResult {
        command: crate::bluetooth::avrcp::AvrcpCommand,
        delivered: bool,
    },
}

/// Result of the assistant's pre-pause probe, returned over a oneshot so the
/// answer can resume only music that was playing before the trigger.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AssistantPauseState {
    pub delivered: bool,
    /// `None` = the target has no Status property (legacy MediaControl1).
    pub was_playing: Option<bool>,
}

/// Public commands INTO the service. Assistant policy and A2DP lifecycle are
/// internal (`BtInternalCommand`); raw sending uses `BtHandle`.
#[derive(Debug)]
#[non_exhaustive]
pub enum BtCommand {
    PairingOn {
        timeout: Duration,
    },
    PairingOff,
    /// Route a media command through AVRCP if a target is connected.
    Media(crate::bluetooth::avrcp::AvrcpCommand),
    /// Set AVRCP absolute volume (0..100) on the source, via the A2DP
    /// MediaTransport1 fd owned by our AAC worker.
    SetVolume {
        pct: u32,
    },
}

/// Internal `BluezService` lifecycle + assistant primitives. `pub(crate)`.
#[derive(Debug)]
pub(crate) enum BtInternalCommand {
    AssistantPause {
        reply: oneshot::Sender<AssistantPauseState>,
    },
    AssistantResume {
        was_playing: bool,
    },
    A2dpConfigured {
        transport: String,
    },
    A2dpCleared {
        transport: String,
    },
    A2dpAcquireFailed {
        transport: String,
    },
    Shutdown,
}

/// Unified internal service channel. `BtHandle` sends `Public`;
/// `MediaEndpoint1` and shutdown send `Internal`.
#[derive(Debug)]
pub(crate) enum BtServiceCommand {
    Public(BtCommand),
    Internal(BtInternalCommand),
}

#[derive(Debug, Default)]
pub struct ServiceState {
    pub devices: DeviceMap,
    pub adapter_path: Option<String>,
    pub pairing_saved: Option<crate::bluetooth::adapter::AdapterSavedVisibility>,
    pub pairing_deadline: Option<std::time::Instant>,
    /// Short grace armed when a device connects while the window is open.
    /// The window stays usable until this deadline (or A2DP setup) instead of
    /// being torn down by the premature ACL-connect signal.
    pub pairing_connect_deadline: Option<std::time::Instant>,
    pub pairing_generation: u64,
}

pub struct BluezService {
    pub cfg: Arc<crate::config::Config>,
    pub state: ServiceState,
    pub events: tokio::sync::mpsc::Sender<BtEvent>,
    cmds: tokio::sync::mpsc::Receiver<BtServiceCommand>,
    /// Clone of the command sender, used by the endpoint event forwarder.
    endpoint_cmds: tokio::sync::mpsc::Sender<BtServiceCommand>,
    current_conn: Option<Arc<zbus::Connection>>,
    pairing_window: Option<Arc<agent::PairingWindowState>>,
    /// One stop flag per active A2DP transport path.
    a2dp_workers: HashMap<String, Arc<AtomicBool>>,
    /// Transport whose fd capsulad currently owns; only that peer may write
    /// `MediaTransport1.Volume` (AVRCP absolute volume toward the source).
    active_transport: Option<String>,
    /// Shared local mute for the A2DP worker while the assistant answers.
    duck: Arc<AtomicBool>,
    /// A2DP vs non-A2DP transport cache; UUID is stable per transport path.
    a2dp_transports: HashMap<String, bool>,
}

impl BluezService {
    /// Spawn `BluezService`, return cloneable `BtHandle`; no raw channels,
    /// no custom IPC. Internal A2DP/shutdown stays `pub(crate)`.
    pub fn spawn(
        cfg: Arc<crate::config::Config>,
        events: tokio::sync::mpsc::Sender<BtEvent>,
        duck: Arc<AtomicBool>,
    ) -> BtHandle {
        let (cmd_tx, cmd_rx) = tokio::sync::mpsc::channel::<BtServiceCommand>(32);
        let endpoint_cmds = cmd_tx.clone();
        let handle = BtHandle::new(cmd_tx);
        let service = BluezService::new(cfg, events, cmd_rx, endpoint_cmds, duck);
        tokio::spawn(service.run());
        handle
    }

    pub(crate) fn new(
        cfg: Arc<crate::config::Config>,
        events: tokio::sync::mpsc::Sender<BtEvent>,
        cmds: tokio::sync::mpsc::Receiver<BtServiceCommand>,
        endpoint_cmds: tokio::sync::mpsc::Sender<BtServiceCommand>,
        duck: Arc<AtomicBool>,
    ) -> BluezService {
        BluezService {
            cfg,
            state: ServiceState::default(),
            events,
            cmds,
            endpoint_cmds,
            current_conn: None,
            pairing_window: None,
            a2dp_workers: HashMap::new(),
            active_transport: None,
            duck,
            a2dp_transports: HashMap::new(),
        }
    }

    /// Run until Shutdown. Reconnects internally with exponential backoff.
    pub async fn run(mut self) {
        let mut backoff = Duration::from_millis(500);
        loop {
            match self.run_once().await {
                Ok(()) => {
                    self.cleanup().await;
                    return;
                }
                Err(e) => {
                    tracing::warn!(error = %e, backoff_ms = backoff.as_millis() as u64,
                        "bluetooth service connection lost; reconnecting");
                    let _ = self.events.send(BtEvent::BluetoothdLost).await;
                }
            }
            tokio::time::sleep(backoff).await;
            backoff = (backoff * 2).min(Duration::from_secs(5));
        }
    }

    async fn cleanup(&mut self) {
        // Close the pairing window state but NEVER touch Powered (spec 14.2).
        let paths: Vec<String> = self.a2dp_workers.keys().cloned().collect();
        for path in paths {
            self.stop_a2dp_worker(&path).await;
        }
        if let (Some(conn), Some(adapter)) = (&self.conn_holder(), &self.state.adapter_path) {
            a2dp::unregister(conn, adapter).await;
            let _ = agent::unregister(conn).await;
        }
    }

    /// Wait for the transport to enter `pending`, then acquire its fd. BlueZ
    /// refuses `TryAcquire` while it is still `idle`, and a source can start
    /// playback long after `SetConfiguration`. Poll with backoff, but only for
    /// `A2DP_ACQUIRE_TIMEOUT`: an unending wait kept a dead worker registered.
    async fn start_a2dp_worker(&mut self, conn: &zbus::Connection, transport: &str) {
        if self.a2dp_workers.contains_key(transport) {
            tracing::debug!(transport, "A2DP worker already running");
            return;
        }
        let stop = Arc::new(AtomicBool::new(false));
        self.a2dp_workers
            .insert(transport.to_string(), stop.clone());
        self.active_transport = Some(transport.to_string());
        let cfg = self.cfg.clone();
        let conn = conn.clone();
        let path = transport.to_string();
        let duck = self.duck.clone();
        let cmd_tx = self.endpoint_cmds.clone();
        tokio::spawn(async move {
            // Build the proxy inside the task: generated zbus proxies borrow
            // the connection/path, so it must outlive the method frame.
            let proxy = match dbus::MediaTransport1Proxy::builder(&conn)
                .path(path.clone())
                .cache_properties(zbus::proxy::CacheProperties::No)
                .build()
                .await
            {
                Ok(p) => p,
                Err(e) => {
                    tracing::warn!(transport = %path, error = %e,
                        "cannot build transport proxy");
                    // The slot was reserved before spawning: release it on
                    // every exit path, otherwise a later `pending` state can
                    // never start a new worker.
                    let _ = cmd_tx
                        .send(BtServiceCommand::Internal(
                            BtInternalCommand::A2dpAcquireFailed {
                                transport: path.clone(),
                            },
                        ))
                        .await;
                    return;
                }
            };
            let stop_wait = stop.clone();
            let path_wait = path.clone();
            let attempt_wait = async move {
                let mut attempt = 0u32;
                loop {
                    if stop_wait.load(Ordering::Relaxed) {
                        return None;
                    }
                    match proxy.try_acquire().await {
                        Ok((fd, read_mtu, write_mtu)) => {
                            tracing::info!(transport = %path_wait, read_mtu, write_mtu,
                                "A2DP transport acquired");
                            return Some((fd, read_mtu));
                        }
                        Err(e) => {
                            attempt += 1;
                            if attempt == 1 || attempt.is_multiple_of(40) {
                                tracing::debug!(transport = %path_wait, attempt, error = %e,
                                    "TryAcquire not ready yet");
                            }
                            let delay = if attempt <= 40 {
                                Duration::from_millis(25)
                            } else {
                                Duration::from_millis(250)
                            };
                            tokio::time::sleep(delay).await;
                        }
                    }
                }
            };
            let acquired = tokio::time::timeout(A2DP_ACQUIRE_TIMEOUT, attempt_wait).await;
            let acquired = match acquired {
                Ok(value) => value,
                Err(_) => {
                    tracing::warn!(transport = %path,
                        timeout_s = A2DP_ACQUIRE_TIMEOUT.as_secs(),
                        "A2DP TryAcquire timed out; waiting for a new pending state");
                    let _ = cmd_tx
                        .send(BtServiceCommand::Internal(
                            BtInternalCommand::A2dpAcquireFailed {
                                transport: path.clone(),
                            },
                        ))
                        .await;
                    return;
                }
            };
            let Some((fd, read_mtu)) = acquired else {
                // Stopped before the transport became available (idle event).
                let _ = cmd_tx
                    .send(BtServiceCommand::Internal(
                        BtInternalCommand::A2dpAcquireFailed {
                            transport: path.clone(),
                        },
                    ))
                    .await;
                return;
            };
            let owned: OwnedFd = fd.into();
            let fail_path = path.clone();
            let fail_tx = cmd_tx.clone();
            tokio::task::spawn_blocking(move || {
                if let Err(e) = crate::audio::a2dp::run_worker(crate::audio::a2dp::A2dpWorkerArgs {
                    cfg,
                    transport_path: path,
                    fd: owned,
                    read_mtu,
                    stop,
                    duck: duck.clone(),
                }) {
                    tracing::warn!(error = %e, "A2DP AAC worker failed");
                    let _ = fail_tx.try_send(BtServiceCommand::Internal(
                        BtInternalCommand::A2dpAcquireFailed {
                            transport: fail_path,
                        },
                    ));
                }
            });
        });
    }

    /// Read the source's current AVRCP volume once, when the A2DP transport is
    /// configured. `VolumeChanged` only fires on later changes; without this
    /// initial read the speaker would keep its local volume until the phone
    /// next touched its volume buttons.
    async fn sync_initial_volume(&self, conn: &zbus::Connection, transport: &str) {
        let proxy = match dbus::MediaTransport1Proxy::builder(conn)
            .path(transport)
            .cache_properties(zbus::proxy::CacheProperties::No)
            .build()
            .await
        {
            Ok(proxy) => proxy,
            Err(e) => {
                tracing::debug!(transport, error = %e, "initial AVRCP volume: no proxy");
                return;
            }
        };
        match proxy.volume().await {
            Ok(vol) => {
                let pct = transport_volume_pct(vol as u32);
                tracing::info!(vol, pct, transport, "initial AVRCP volume");
                let _ = self.events.send(BtEvent::VolumeChanged { pct }).await;
            }
            Err(e) => tracing::debug!(transport, error = %e,
                "initial AVRCP volume unavailable; keeping local volume"),
        }
    }

    async fn stop_a2dp_worker(&mut self, transport: &str) {
        if self.active_transport.as_deref() == Some(transport) {
            self.active_transport = None;
        }
        if let Some(stop) = self.a2dp_workers.remove(transport) {
            stop.store(true, Ordering::Relaxed);
            tracing::info!(transport, "stopping A2DP AAC worker");
        }
        if let Some(conn) = &self.current_conn
            && let Ok(proxy) = dbus::MediaTransport1Proxy::builder(conn)
                .path(transport)
                .build()
                .await
        {
            let _ = proxy.release().await;
        }
    }

    /// BlueZ keeps the same MediaTransport1 object across an AVDTP
    /// suspend/resume. When it reports `idle`, the fd acquired earlier stops
    /// delivering RTP, so the worker must be released. A later `pending` has
    /// to re-acquire it; otherwise the player reports "playing" while the
    /// transport stays idle and there is no sound until a BT reconnect.
    async fn on_transport_state(&mut self, conn: &zbus::Connection, transport: &str, state: &str) {
        if state == "idle" {
            tracing::info!(transport, "A2DP transport idle; releasing worker");
            self.stop_a2dp_worker(transport).await;
        } else if state == "pending" && !self.a2dp_workers.contains_key(transport) {
            tracing::info!(transport, "A2DP transport pending; re-acquiring");
            self.start_a2dp_worker(conn, transport).await;
        }
    }

    fn conn_holder(&self) -> Option<&zbus::Connection> {
        self.current_conn.as_ref().map(|c| c.as_ref())
    }

    async fn run_once(&mut self) -> Result<(), zbus::Error> {
        // 1. System bus (spec 14.2 step 1).
        let conn = zbus::Connection::system().await?;
        self.current_conn = Some(Arc::new(conn.clone()));
        self.active_transport = None;

        // 1.5 Bus match rules for the signals the daemon consumes. The bus
        // only delivers a signal to connections with a matching rule, and
        // zbus registers rules per proxy — for its own interface and exact
        // object path only. Our MediaTransport1Proxy is created only after a
        // transport state change arrives, so without an explicit rule BlueZ
        // never delivered MediaTransport1 PropertiesChanged at all: phone-side
        // volume changes were never seen (device report 2026-11-21). The
        // Device1 rule covers LIVE connect/disconnect events (the snapshot in
        // step 6 only covers devices connected at daemon start);
        // NameOwnerChanged covers bluetoothd restart detection.
        //
        // MediaTransport1 signals are observer-only here (AVRCP volume +
        // A2dpActive logging). The fd is acquired by our A2DP endpoint worker;
        // this service only mirrors the properties.
        let rules = [
            (
                MatchRule::builder()
                    .msg_type(zbus::message::Type::Signal)
                    .sender("org.bluez")
                    .interface("org.freedesktop.DBus.Properties")
                    .member("PropertiesChanged")
                    .add_arg("org.bluez.MediaTransport1")
                    .build()?,
                "AVRCP volume + A2DP stream state (observer)",
            ),
            (
                MatchRule::builder()
                    .msg_type(zbus::message::Type::Signal)
                    .sender("org.bluez")
                    .interface("org.freedesktop.DBus.Properties")
                    .member("PropertiesChanged")
                    .add_arg("org.bluez.Device1")
                    .build()?,
                "live device connect/disconnect",
            ),
            (
                MatchRule::builder()
                    .msg_type(zbus::message::Type::Signal)
                    .sender("org.bluez")
                    .interface("org.freedesktop.DBus.ObjectManager")
                    .member("InterfacesAdded")
                    .build()?,
                "live AVRCP player objects",
            ),
            (
                MatchRule::builder()
                    .msg_type(zbus::message::Type::Signal)
                    .sender("org.bluez")
                    .interface("org.freedesktop.DBus.ObjectManager")
                    .member("InterfacesRemoved")
                    .build()?,
                "AVRCP player object removal",
            ),
            (
                MatchRule::builder()
                    .msg_type(zbus::message::Type::Signal)
                    .sender("org.freedesktop.DBus")
                    .interface("org.freedesktop.DBus")
                    .member("NameOwnerChanged")
                    .add_arg("org.bluez")
                    .build()?,
                "bluetoothd restart detection",
            ),
        ];
        for (rule, why) in rules {
            // Dedicated stream keeps the rule registered for the lifetime of
            // this connection (dropping it deregisters the rule). The main
            // loop below receives the same messages via the connection's
            // unfiltered channel (broadcast fan-out), so the rule stream is
            // only drained to keep its queue from filling.
            let mut stream = MessageStream::for_match_rule(rule, &conn, None).await?;
            tokio::spawn(async move { while stream.next().await.is_some() {} });
            tracing::info!(why, "bus match rule registered");
        }

        // 2. Find adapter via ObjectManager (spec 14.2 step 2).
        let adapter_path = adapter::find_adapter_path(&conn)
            .await?
            .ok_or_else(|| zbus::Error::Failure("no BlueZ adapter found".into()))?;
        tracing::info!(path = %adapter_path, "adapter found");
        self.state.adapter_path = Some(adapter_path.clone());
        let adapter = Adapter::new(self.current_conn.clone().expect("conn set"), &adapter_path);

        // 3. Read state + auto-power (spec 14.2 steps 3-4).
        let st = adapter.read_state().await?;
        tracing::info!(?st, "adapter state");
        let powered = adapter.ensure_powered(&self.cfg).await?;

        // 4. Register agent (spec 14.2 step 5).
        // A new bus connection means a brand-new agent/window. Deadlines from
        // the previous connection are stale (already in the past) and would
        // otherwise close the fresh window immediately.
        self.state.pairing_deadline = None;
        self.state.pairing_connect_deadline = None;
        let window = Arc::new(agent::PairingWindowState::default());
        self.pairing_window = Some(window.clone());
        if powered {
            agent::register(&conn, window).await?;
        }

        // 5. Register our own A2DP AAC sink endpoint. PulseAudio's bluetooth
        //    modules are disabled in system.pa, so this is the only sink
        //    endpoint the phone can select. Endpoint callbacks are forwarded
        //    into the command channel below (never do D-Bus fd work in the
        //    method handler itself).
        let (endpoint_tx, mut endpoint_rx) = tokio::sync::mpsc::unbounded_channel();
        let endpoint_cmds = self.endpoint_cmds.clone();
        tokio::spawn(async move {
            while let Some(event) = endpoint_rx.recv().await {
                let cmd = match event {
                    a2dp::EndpointEvent::Configured { transport } => {
                        BtServiceCommand::Internal(BtInternalCommand::A2dpConfigured { transport })
                    }
                    a2dp::EndpointEvent::Cleared { transport } => {
                        BtServiceCommand::Internal(BtInternalCommand::A2dpCleared { transport })
                    }
                };
                if endpoint_cmds.send(cmd).await.is_err() {
                    break;
                }
            }
        });
        a2dp::register(
            &conn,
            endpoint_tx,
            &adapter_path,
            self.cfg.a2dp_aac_max_bitrate_kbps,
        )
        .await?;

        // 6. Initial device snapshot (spec 14.6 steps 2-3).
        let om = zbus::fdo::ObjectManagerProxy::builder(&conn)
            .destination("org.bluez")
            .path("/")
            .build()
            .await?;
        let objects = om.get_managed_objects().await?;
        self.state.devices.apply_snapshot(&objects);

        // Devices already connected at daemon start (or reconnecting faster
        // than our startup) never produce a `Connected` PropertiesChanged, so
        // the daemon saw no connect event: no animation, no sound (device
        // report 2026-11-21). Emit DeviceConnected for snapshot-connected
        // devices once, so the orchestrator can play its connect effect.
        let already_connected: Vec<(String, String)> = self
            .state
            .devices
            .connected()
            .into_iter()
            .map(|d| {
                let name = if d.name.is_empty() {
                    d.alias.clone()
                } else {
                    d.name.clone()
                };
                (d.path.clone(), name)
            })
            .collect();
        for (path, name) in already_connected {
            tracing::info!(%path, %name, "BT device already connected (snapshot)");
            let _ = self
                .events
                .send(BtEvent::DeviceConnected { path, name })
                .await;
        }

        // 7. Signal monitor loop (spec 14.6 steps 1/4).
        let mut stream = MessageStream::from(conn.clone());
        loop {
            // Pairing window timer with generation (spec 16.4). The earlier of
            // the full window deadline and the post-connect grace wins; the
            // boolean tells us which one fired so the log/event stays honest.
            let (deadline, connect_grace) = effective_pairing_deadline(
                self.state.pairing_deadline,
                self.state.pairing_connect_deadline,
            );
            let sleep = async {
                match deadline {
                    Some(d) => tokio::time::sleep_until(tokio::time::Instant::from_std(d)).await,
                    None => std::future::pending::<()>().await,
                }
            };
            let msg = tokio::select! {
                m = stream.next() => m,
                _ = sleep => {
                    if connect_grace {
                        tracing::info!(grace_s = PAIRING_CONNECT_GRACE.as_secs(),
                            "pairing connect grace expired; closing window");
                    }
                    // `timed_out=false` for the connect grace: it was not the
                    // user's pairing-window timeout.
                    self.close_pairing(&adapter, !connect_grace).await;
                    continue;
                }
                cmd = self.cmds.recv() => {
                    match cmd {
                        Some(BtServiceCommand::Public(BtCommand::PairingOn { timeout })) => {
                            self.open_pairing(&adapter, timeout).await;
                            continue;
                        }
                        Some(BtServiceCommand::Public(BtCommand::PairingOff)) => {
                            self.close_pairing(&adapter, false).await;
                            continue;
                        }
                        Some(BtServiceCommand::Public(BtCommand::Media(avrcp_cmd))) => {
                            let avrcp = crate::bluetooth::avrcp::Avrcp::new(self.current_conn.clone().unwrap());
                            let delivered = avrcp
                                .send(&self.state.devices, avrcp_cmd)
                                .await
                                .unwrap_or(false);
                            let _ = self
                                .events
                                .send(BtEvent::AvrcpResult { command: avrcp_cmd, delivered })
                                .await;
                            continue;
                        }
                        Some(BtServiceCommand::Internal(BtInternalCommand::AssistantPause { reply })) => {
                            let state = if let Some(conn) = self.current_conn.clone() {
                                let avrcp = crate::bluetooth::avrcp::Avrcp::new(conn);
                                let was_playing = avrcp.playback_status(&self.state.devices).await;
                                let delivered = avrcp
                                    .send(&self.state.devices, crate::bluetooth::avrcp::AvrcpCommand::Pause)
                                    .await
                                    .unwrap_or(false);
                                AssistantPauseState { delivered, was_playing }
                            } else {
                                AssistantPauseState { delivered: false, was_playing: None }
                            };
                            tracing::info!(?state, "assistant AVRCP pause probe");
                            let _ = reply.send(state);
                            continue;
                        }
                        Some(BtServiceCommand::Internal(BtInternalCommand::AssistantResume { was_playing })) => {
                            if was_playing {
                                if let Some(conn) = self.current_conn.clone() {
                                    let avrcp = crate::bluetooth::avrcp::Avrcp::new(conn);
                                    let delivered = avrcp
                                        .send(
                                            &self.state.devices,
                                            crate::bluetooth::avrcp::AvrcpCommand::Play,
                                        )
                                        .await
                                        .unwrap_or(false);
                                    tracing::info!(delivered, "assistant AVRCP resume");
                                }
                            } else {
                                tracing::debug!("assistant resume skipped: music was not playing");
                            }
                            continue;
                        }
                        Some(BtServiceCommand::Public(BtCommand::SetVolume { pct })) => {
                            self.send_avrcp_volume(&conn, pct).await;
                            continue;
                        }
                        Some(BtServiceCommand::Internal(BtInternalCommand::A2dpConfigured { transport })) => {
                            // Audio is flowing: the device we kept the window
                            // open for is fully set up. No need to wait out
                            // the rest of the connect grace.
                            if self.state.pairing_connect_deadline.is_some() {
                                tracing::info!(%transport,
                                    "A2DP configured during pairing connect grace; closing window");
                                self.close_pairing(&adapter, false).await;
                            }
                            self.sync_initial_volume(&conn, &transport).await;
                            self.start_a2dp_worker(&conn, &transport).await;
                            continue;
                        }
                        Some(BtServiceCommand::Internal(BtInternalCommand::A2dpCleared { transport })) => {
                            self.stop_a2dp_worker(&transport).await;
                            continue;
                        }
                        Some(BtServiceCommand::Internal(BtInternalCommand::A2dpAcquireFailed { transport })) => {
                            // No fd was acquired, so only drop the reserved
                            // slot. A later State=pending signal can retry.
                            self.a2dp_workers.remove(&transport);
                            if self.active_transport.as_deref() == Some(&transport) {
                                self.active_transport = None;
                            }
                            continue;
                        }
                        Some(BtServiceCommand::Internal(BtInternalCommand::Shutdown)) | None => return Ok(()),
                    }
                }
            };
            let Some(Ok(msg)) = msg else {
                return Err(zbus::Error::Failure("connection closed".into()));
            };

            let msg: Arc<zbus::message::Message> = msg.into();
            self.handle_message(&self.current_conn.clone().expect("conn"), msg)
                .await?;
        }
    }

    /// Push AVRCP absolute volume toward the connected source.
    ///
    /// BlueZ only lets the D-Bus peer that acquired the A2DP transport write
    /// `MediaTransport1.Volume`; capsulad's AAC worker owns that fd, so this
    /// is the same connection and the write is accepted (verified on device
    /// 2026-11-23 with moonstone).
    async fn send_avrcp_volume(&self, conn: &zbus::Connection, pct: u32) {
        let Some(transport) = self.active_transport.clone() else {
            tracing::debug!(pct, "AVRCP volume skipped: no acquired A2DP transport");
            return;
        };
        let byte = pct_to_transport_volume(pct);
        let proxy = match dbus::MediaTransport1Proxy::builder(conn)
            .path(transport.as_str())
            .cache_properties(zbus::proxy::CacheProperties::No)
            .build()
            .await
        {
            Ok(proxy) => proxy,
            Err(e) => {
                tracing::warn!(transport = %transport, error = %e, "cannot build volume proxy");
                return;
            }
        };
        match proxy.set_volume(byte).await {
            Ok(()) => tracing::info!(pct, vol = byte, transport = %transport,
                "AVRCP absolute volume sent"),
            Err(e) => tracing::warn!(pct, vol = byte, transport = %transport, error = %e,
                "AVRCP absolute volume write failed"),
        }
    }

    async fn open_pairing(&mut self, adapter: &Adapter, timeout: Duration) {
        // Repeated triple tap extends the deadline (spec 14.4 recommendation).
        self.state.pairing_generation += 1;
        match adapter.pairing_window_open().await {
            Ok(saved) => {
                if let Some(window) = &self.pairing_window {
                    window.set_open(true);
                }
                self.state.pairing_saved = Some(saved);
                self.state.pairing_deadline = Some(std::time::Instant::now() + timeout);
                // A new triple tap starts a fresh window: an older connect
                // grace must not close it.
                self.state.pairing_connect_deadline = None;
                tracing::info!(
                    timeout_s = timeout.as_secs(),
                    generation = self.state.pairing_generation,
                    "pairing window open"
                );
            }
            Err(e) => tracing::warn!(error = %e, "cannot open pairing window"),
        }
    }

    async fn close_pairing(&mut self, adapter: &Adapter, timed_out: bool) {
        if !pairing_close_needed(&self.state, self.pairing_window.as_deref()) {
            tracing::debug!("pairing close ignored: window already closed");
            return;
        }
        let saved = self.state.pairing_saved.take();
        if let Err(e) = adapter.pairing_window_close(saved).await {
            tracing::warn!(error = %e, "pairing window close failed");
        }
        if let Some(window) = &self.pairing_window {
            window.set_open(false);
        }
        self.state.pairing_deadline = None;
        self.state.pairing_connect_deadline = None;
        tracing::info!(timed_out, "pairing window closed (Powered untouched)");
        let _ = self
            .events
            .send(BtEvent::PairingWindowClosed { timed_out })
            .await;
    }

    async fn handle_message(
        &mut self,
        conn: &Arc<zbus::Connection>,
        msg: Arc<zbus::message::Message>,
    ) -> Result<(), zbus::Error> {
        let header: Header<'_> = msg.header();
        let Some(member) = header.member().map(|m| m.as_str()) else {
            return Ok(());
        };
        let iface = header.interface().map(|i| i.as_str()).unwrap_or_default();
        let body = msg.body();
        match (iface, member) {
            ("org.freedesktop.DBus.Properties", "PropertiesChanged") => {
                let Ok((changed_iface, props, _invalidated)) = body.deserialize::<(
                    String,
                    std::collections::HashMap<String, OwnedVariant>,
                    Vec<String>,
                )>() else {
                    return Ok(());
                };
                let sender_path = header.path().map(|p| p.as_str()).unwrap_or_default();
                // Device connect/disconnect events (spec 16.2).
                if changed_iface == "org.bluez.Device1" {
                    let connected = props
                        .get("Connected")
                        .and_then(|v| v.downcast_ref::<bool>().ok());
                    if let Some(connected) = connected {
                        let name = props
                            .get("Alias")
                            .or_else(|| props.get("Name"))
                            .and_then(|v| v.downcast_ref::<String>().ok())
                            .unwrap_or_else(|| sender_path.to_string());
                        let event = if connected {
                            BtEvent::DeviceConnected {
                                path: sender_path.to_string(),
                                name,
                            }
                        } else {
                            BtEvent::DeviceDisconnected {
                                path: sender_path.to_string(),
                                name,
                            }
                        };
                        // On connect: finish pairing mode (spec 16.2 BT
                        // connected) — but only after the Just Works handshake
                        // has had time to finish. ACL `Connected` fires before
                        // authentication; closing here made our agent reject
                        // the pairing request and bluetoothd answered status
                        // 0x5 with an immediate disconnect (2026-11-23).
                        if connected && self.state.pairing_deadline.is_some() {
                            let until = std::time::Instant::now() + PAIRING_CONNECT_GRACE;
                            self.state.pairing_connect_deadline = Some(
                                self.state
                                    .pairing_connect_deadline
                                    .map_or(until, |d| d.max(until)),
                            );
                            tracing::info!(
                                path = %sender_path,
                                grace_s = PAIRING_CONNECT_GRACE.as_secs(),
                                "device connected during pairing window; deferring close"
                            );
                        }
                        let _ = self.events.send(event).await;
                    }
                }
                // MediaTransport observer (A2DP stream state + AVRCP volume).
                // The fd belongs to our A2DP worker; only the properties are
                // mirrored for the orchestrator.
                if changed_iface == "org.bluez.MediaTransport1" {
                    // AVRCP absolute volume from the phone (byte 0..127).
                    // Mirrored on every transport of the device, so no UUID
                    // gate here.
                    if let Some(vol) = transport_volume(&props) {
                        let pct = transport_volume_pct(vol);
                        tracing::debug!(vol, pct, "MediaTransport volume changed");
                        let _ = self.events.send(BtEvent::VolumeChanged { pct }).await;
                    }
                    if let Some(state) = props
                        .get("State")
                        .and_then(|v| v.downcast_ref::<String>().ok())
                    {
                        // Only the A2DP sink transport carries audio (uuid
                        // 0000110b). AVRCP volume transports also emit State
                        // changes (player active/inactive) — those are not
                        // the audio stream.
                        if self.transport_is_a2dp(conn, sender_path).await {
                            let active = state == "active";
                            tracing::info!(transport = %sender_path, state,
                                "A2DP stream state (capsulad owns the transport)");
                            self.on_transport_state(conn, sender_path, state.as_str())
                                .await;
                            let _ = self.events.send(BtEvent::A2dpActive(active)).await;
                        } else {
                            tracing::debug!(transport = %sender_path, state,
                                "non-A2DP transport state change; ignored");
                        }
                    }
                }
                self.state
                    .devices
                    .apply_props_changed(sender_path, &changed_iface, &props);
            }
            ("org.freedesktop.DBus.ObjectManager", "InterfacesAdded") => {
                let Ok((path, interfaces)) = body.deserialize::<(
                    zbus::ObjectPath<'_>,
                    std::collections::HashMap<
                        zbus::names::OwnedInterfaceName,
                        std::collections::HashMap<String, OwnedVariant>,
                    >,
                )>() else {
                    return Ok(());
                };
                self.state
                    .devices
                    .apply_iface_added(path.as_str(), &interfaces);
                // MediaTransport1 objects created at stream setup are only
                // mirrored into the device map; our AAC worker is started by
                // MediaEndpoint1::SetConfiguration (not by this signal).
                // The State mirror (A2dpActive) fires on PropertiesChanged.
            }
            ("org.freedesktop.DBus.ObjectManager", "InterfacesRemoved") => {
                let Ok((path, interfaces)) =
                    body.deserialize::<(zbus::ObjectPath<'_>, Vec<String>)>()
                else {
                    return Ok(());
                };
                self.state
                    .devices
                    .apply_iface_removed(path.as_str(), &interfaces);
                if interfaces.iter().any(|i| i == "org.bluez.MediaTransport1")
                    && self.a2dp_workers.contains_key(path.as_str())
                {
                    let transport = path.to_string();
                    self.stop_a2dp_worker(&transport).await;
                }
            }
            ("org.freedesktop.DBus", "NameOwnerChanged") => {
                let Ok((name, old, new)) = body.deserialize::<(String, String, String)>() else {
                    return Ok(());
                };
                if name == "org.bluez" && !old.is_empty() && new.is_empty() {
                    tracing::warn!("bluetoothd disappeared; re-registering");
                    return Err(zbus::Error::Failure("bluetoothd gone".into())); // triggers reconnect
                }
            }
            _ => {}
        }
        Ok(())
    }
}

/// Read the transport UUID and check it is the A2DP sink transport (the
/// AVRCP volume transport shares the MediaTransport1 interface and path
/// pattern but carries no audio stream). Failures are WARN — they were
/// silent debug once and swallowed the whole AVRCP volume chain on the
/// device (2026-11-21); now visible in the default log level.
impl BluezService {
    async fn transport_is_a2dp(&mut self, conn: &zbus::Connection, path: &str) -> bool {
        if let Some(cached) = self.a2dp_transports.get(path) {
            return *cached;
        }
        let proxy = match crate::bluetooth::dbus::MediaTransport1Proxy::builder(conn)
            .path(path)
            .cache_properties(zbus::proxy::CacheProperties::No)
            .build()
            .await
        {
            Ok(p) => p,
            Err(e) => {
                tracing::warn!(transport = %path, error = %e, "cannot build transport proxy");
                return false;
            }
        };
        match proxy.uuid().await {
            Ok(u) => {
                let is_a2dp = u == A2DP_SINK_UUID;
                self.a2dp_transports.insert(path.to_string(), is_a2dp);
                is_a2dp
            }
            Err(e) => {
                tracing::warn!(transport = %path, error = %e, "cannot read transport UUID");
                false
            }
        }
    }
}

/// Map the gesture's 0..100 percent volume onto BlueZ's 0..127 AVRCP byte.
fn pct_to_transport_volume(pct: u32) -> u16 {
    ((pct.clamp(0, 100) * 127 + 50) / 100) as u16
}

/// Map BlueZ's 0..127 AVRCP byte onto the 0..100 UI percentage.
fn transport_volume_pct(vol: u32) -> u32 {
    (vol.min(127) * 100 + 63) / 127
}

/// Extract the transport volume (0..127) from MediaTransport1 properties.
///
/// Device report 2026-11-21 (evening, still broken after the match-rule and
/// `UUID` fixes): BlueZ declares the property as
/// `uint16 Volume [readwrite, optional]` (doc/media-api.txt) — the variant on
/// the wire is a **u16**. The previous code downcast the variant to `u8` and
/// `u32` only, so EVERY PropertiesChanged carrying Volume failed the
/// downcast and was silently dropped: the phone/PC volume buttons never
/// reached the speaker. u16 is tried first, u8/u32 stay as defensive
/// fallbacks for other BlueZ builds.
fn transport_volume(props: &std::collections::HashMap<String, OwnedVariant>) -> Option<u32> {
    let v = props.get("Volume")?;
    if let Ok(vol) = v.downcast_ref::<u16>() {
        return Some(vol as u32);
    }
    if let Ok(vol) = v.downcast_ref::<u8>() {
        return Some(vol as u32);
    }
    if let Ok(vol) = v.downcast_ref::<u32>() {
        return Some(vol);
    }
    tracing::debug!("MediaTransport Volume variant is neither u16/u8/u32; ignored");
    None
}

/// Which deadline the monitor loop should wait on, and whether it is the
/// short post-connect grace (as opposed to the full pairing-window timeout).
/// The earlier deadline wins; ties belong to the real window.
fn effective_pairing_deadline(
    window: Option<std::time::Instant>,
    connect: Option<std::time::Instant>,
) -> (Option<std::time::Instant>, bool) {
    match (window, connect) {
        (Some(w), Some(c)) if c < w => (Some(c), true),
        (Some(w), Some(_c)) => (Some(w), false),
        (Some(w), None) => (Some(w), false),
        (None, Some(c)) => (Some(c), true),
        (None, None) => (None, false),
    }
}

/// A mirrored `PairingOff` can arrive after the service already closed the
/// window (e.g. from `BtEvent::PairingWindowClosed`). Closing again would emit
/// a second event and restore visibility twice, so require real open state.
fn pairing_close_needed(state: &ServiceState, window: Option<&agent::PairingWindowState>) -> bool {
    state.pairing_deadline.is_some()
        || state.pairing_connect_deadline.is_some()
        || state.pairing_saved.is_some()
        || window.is_some_and(agent::PairingWindowState::is_open)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn props_of(
        pairs: Vec<(&str, OwnedVariant)>,
    ) -> std::collections::HashMap<String, OwnedVariant> {
        pairs.into_iter().map(|(k, v)| (k.to_string(), v)).collect()
    }

    fn v16(x: u16) -> OwnedVariant {
        OwnedVariant::from(x)
    }

    fn v8(x: u8) -> OwnedVariant {
        OwnedVariant::from(x)
    }

    fn v32(x: u32) -> OwnedVariant {
        OwnedVariant::from(x)
    }

    fn vi32(x: i32) -> OwnedVariant {
        OwnedVariant::from(x)
    }

    fn vstr(s: &str) -> OwnedVariant {
        // OwnedVariant has no From<&str>; go through zvariant::Str.
        let v = zbus::Str::from(s);
        OwnedVariant::from(v)
    }

    /// Device report 2026-11-21: BlueZ `Volume` is uint16 (doc/media-api.txt);
    /// the old u8/u32-only downcast silently dropped EVERY volume change, so
    /// phone/PC volume never reached the speaker.
    #[test]
    fn pct_to_transport_volume_mapping() {
        assert_eq!(pct_to_transport_volume(0), 0);
        assert_eq!(pct_to_transport_volume(50), 64);
        assert_eq!(pct_to_transport_volume(100), 127);
        // Clamp defensive out-of-range values.
        assert_eq!(pct_to_transport_volume(150), 127);
    }

    #[test]
    fn transport_volume_reads_uint16() {
        let props = props_of(vec![("Volume", v16(70))]);
        assert_eq!(transport_volume(&props), Some(70));
        let props = props_of(vec![("Volume", v16(127))]);
        assert_eq!(transport_volume(&props), Some(127));
        let props = props_of(vec![("Volume", v16(0))]);
        assert_eq!(transport_volume(&props), Some(0));
    }

    #[test]
    fn transport_volume_fallbacks_and_misses() {
        // Defensive fallbacks (other BlueZ builds).
        let props = props_of(vec![("Volume", v8(64))]);
        assert_eq!(transport_volume(&props), Some(64));
        let props = props_of(vec![("Volume", v32(64))]);
        assert_eq!(transport_volume(&props), Some(64));
        // No Volume property at all / wrong type.
        let props = props_of(vec![("State", vstr("pending"))]);
        assert_eq!(transport_volume(&props), None);
        let props = props_of(vec![("Volume", vi32(64))]);
        assert_eq!(transport_volume(&props), None);
    }

    #[test]
    fn transport_volume_mapping_to_pct() {
        // 0..127 -> 0..100 (same rounding as the signal handler).
        assert_eq!(transport_volume_pct(70), 55);
        assert_eq!(transport_volume_pct(127), 100);
        assert_eq!(transport_volume_pct(200), 100);
    }

    /// The ACL-connect grace must win over the long window deadline, but a
    /// full window timeout must still be reported as `timed_out=true`.
    #[test]
    fn pairing_deadline_prefers_earlier_connect_grace() {
        let now = std::time::Instant::now();
        let window = now + Duration::from_secs(120);
        let connect = now + PAIRING_CONNECT_GRACE;

        assert_eq!(
            effective_pairing_deadline(Some(window), Some(connect)),
            (Some(connect), true)
        );
        // Ties are not a grace expiry.
        assert_eq!(
            effective_pairing_deadline(Some(connect), Some(connect)),
            (Some(connect), false)
        );
        assert_eq!(
            effective_pairing_deadline(Some(window), None),
            (Some(window), false)
        );
        assert_eq!(
            effective_pairing_deadline(None, Some(connect)),
            (Some(connect), true)
        );
        assert_eq!(effective_pairing_deadline(None, None), (None, false));
    }

    /// The orchestrator mirrors `PairingOff` on `PairingWindowClosed`; by then
    /// the service has already cleared its state, so that redundant command
    /// must not close (and re-announce) the window a second time.
    #[test]
    fn redundant_pairing_close_is_ignored() {
        let window = Arc::new(agent::PairingWindowState::default());
        let state = ServiceState::default();
        assert!(!pairing_close_needed(&state, Some(&window)));

        // A connect grace alone keeps the window closable: the grace timer
        // reaches this same method when it expires.
        let state = ServiceState {
            pairing_connect_deadline: Some(std::time::Instant::now() + PAIRING_CONNECT_GRACE),
            ..Default::default()
        };
        assert!(pairing_close_needed(&state, Some(&window)));

        // Once close_pairing() has taken the saved state and cleared deadlines,
        // a mirrored command must be a no-op even if the agent object lingers.
        let state = ServiceState::default();
        window.set_open(false);
        assert!(!pairing_close_needed(&state, Some(&window)));
    }
}
