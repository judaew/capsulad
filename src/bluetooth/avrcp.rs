//! AVRCP control (spec 14.7/16.1): Play/Pause/Next/Previous toward the
//! active phone.
//!
//! bluetoothd 5.65 ships BOTH `org.bluez.MediaPlayer1` (remote AVRCP target
//! player object, attached under the device path) and the deprecated
//! `org.bluez.MediaControl1` (verified in the audited binary,
//! docs/architecture.md §5). Selection happens per device at runtime:
//! MediaPlayer1 when a player object exists for the active device, otherwise
//! MediaControl1. If a player object exists but is stale/disconnected or its
//! call fails, the command still falls through to MediaControl1 before the
//! caller's local MusicLane fallback. No deeper chain.

use std::sync::Arc;

use crate::bluetooth::dbus::{MediaControl1Proxy, MediaPlayer1Proxy};
use crate::bluetooth::devices::DeviceMap;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum AvrcpCommand {
    Play,
    Pause,
    Next,
    Prev,
}

impl AvrcpCommand {
    pub fn as_str(&self) -> &'static str {
        match self {
            AvrcpCommand::Play => "play",
            AvrcpCommand::Pause => "pause",
            AvrcpCommand::Next => "next",
            AvrcpCommand::Prev => "prev",
        }
    }
}

pub struct Avrcp {
    conn: Arc<zbus::Connection>,
}

impl Avrcp {
    pub fn new(conn: Arc<zbus::Connection>) -> Avrcp {
        Avrcp { conn }
    }

    /// `true` when the active player reports `Status=playing`, `false` for
    /// `paused`/`stopped`/`ready`, `None` when no player exposes the property
    /// (e.g. legacy MediaControl1). Must be read BEFORE sending Pause so the
    /// assistant can resume only music that was actually playing.
    pub async fn playback_status(&self, devices: &DeviceMap) -> Option<bool> {
        let player_path = devices.active_player.clone()?;
        if devices.active_device().is_some_and(|d| !d.connected) {
            return None;
        }
        let player = MediaPlayer1Proxy::builder(&self.conn)
            .path(player_path.as_str())
            .cache_properties(zbus::proxy::CacheProperties::No)
            .build()
            .await
            .ok()?;
        let status = player.status().await.ok()?;
        tracing::debug!(status = %status, "AVRCP playback status before pause");
        Some(status.eq_ignore_ascii_case("playing"))
    }

    /// Send a media command to the active AVRCP target. Returns Ok(false)
    /// when there is nothing to control (caller routes to MusicLane).
    pub async fn send(&self, devices: &DeviceMap, cmd: AvrcpCommand) -> zbus::Result<bool> {
        // 1. Active player object for the active device. Any failure here is
        // a reason to try the legacy object, not to give up on AVRCP: BlueZ
        // 5.65 exposes both and a stale MediaPlayer1 is common after reconnect.
        if let Some(player_path) = devices.active_player.clone() {
            let active_connected = devices.active_device().is_some_and(|dev| dev.connected);
            if !active_connected {
                tracing::debug!(path = %player_path, "active device not connected; trying MediaControl1");
            } else {
                match MediaPlayer1Proxy::builder(&self.conn)
                    .path(player_path.as_str())
                    .cache_properties(zbus::proxy::CacheProperties::No)
                    .build()
                    .await
                {
                    Ok(player) => {
                        let res = match cmd {
                            AvrcpCommand::Play => player.play().await,
                            AvrcpCommand::Pause => player.pause().await,
                            AvrcpCommand::Next => player.next().await,
                            AvrcpCommand::Prev => player.previous().await,
                        };
                        match res {
                            Ok(()) => {
                                tracing::info!(via = "MediaPlayer1", path = %player_path,
                                    command = cmd.as_str(), "AVRCP command sent");
                                return Ok(true);
                            }
                            Err(e) => tracing::warn!(error = %e, path = %player_path,
                                "MediaPlayer1 command failed; trying MediaControl1"),
                        }
                    }
                    Err(e) => tracing::warn!(error = %e, path = %player_path,
                        "MediaPlayer1 proxy failed; trying MediaControl1"),
                }
            }
        }

        // 2. Compat: MediaControl1 on the connected device path.
        for dev in devices.connected() {
            if !dev.has_media_control {
                continue;
            }
            let control = match MediaControl1Proxy::builder(&self.conn)
                .path(dev.path.as_str())
                .cache_properties(zbus::proxy::CacheProperties::No)
                .build()
                .await
            {
                Ok(control) => control,
                Err(e) => {
                    tracing::warn!(error = %e, path = %dev.path, "MediaControl1 proxy failed");
                    continue;
                }
            };
            let ctl_connected = control.connected().await.unwrap_or(false);
            if !ctl_connected {
                continue;
            }
            let res = match cmd {
                AvrcpCommand::Play => control.play().await,
                AvrcpCommand::Pause => control.pause().await,
                AvrcpCommand::Next => control.next().await,
                AvrcpCommand::Prev => control.previous().await,
            };
            match res {
                Ok(()) => {
                    tracing::info!(via = "MediaControl1", path = %dev.path, command = cmd.as_str(),
                        "AVRCP command sent");
                    return Ok(true);
                }
                Err(e) => {
                    tracing::warn!(error = %e, path = %dev.path, "MediaControl1 command failed");
                }
            }
        }
        // Nothing on either AVRCP API: the caller routes to MusicLane.
        Ok(false)
    }
}
