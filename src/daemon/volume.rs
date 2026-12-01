//! `VolumeController`: `mus_volume`, `sys_volume` boundary and source routing.
//!
//! `sys_volume` stays file-backed `SoundsLane` PCM gain. Local `mus_volume`
//! may be persisted; BT/AVRCP, AirPlay/AP1 and memory-only cast sources are
//! not. `VolumeApi` owns `master` sink volume. no custom IPC.

use std::time::{Duration, Instant};

use crate::audio::{VolumeApi, VolumeSource};
use crate::bluetooth::BtHandle;
use crate::config::Config;

/// State machine for music/source volume and rotate feedback.
#[derive(Debug)]
pub struct VolumeController {
    pub current: u32,
    /// Volume captured at rotate start.
    pub at_start: Option<u32>,
    pub cumulative_deg: f64,
    /// Throttle for actual volume apply (PulseAudio or AVRCP).
    pub last_apply: Instant,
    /// Last 10% step already announced with `13_volume_touch`.
    pub last_sound_step: Option<u32>,
    /// Level restored by `unmute`; remembered when `mute` sets volume to zero.
    pub last_nonzero: Option<u32>,
    /// Internal `master` sink-volume backend (`pactl` today, no custom IPC).
    pub volume_api: VolumeApi,
}

impl VolumeController {
    pub fn new(cfg: &Config) -> VolumeController {
        VolumeController {
            current: crate::config::load_mus_volume(cfg),
            at_start: None,
            cumulative_deg: 0.0,
            last_apply: Instant::now() - Duration::from_secs(3600),
            last_sound_step: None,
            last_nonzero: None,
            volume_api: VolumeApi::new(),
        }
    }

    /// Target volume for accumulated gesture degrees.
    pub fn target(&self, cfg: &Config) -> u32 {
        let Some(start) = self.at_start else {
            return self.current;
        };
        let delta = (self.cumulative_deg / cfg.volume_deg_per_percent).round() as i64;
        (start as i64 + delta).clamp(0, 100) as u32
    }

    pub fn mark_sound_step(&mut self, pct: u32) {
        self.last_sound_step = Some(pct / 10);
    }

    pub fn crossed_sound_step(&mut self, target: u32) -> bool {
        let step = target / 10;
        let crossed = self.last_sound_step.is_some_and(|prev| prev != step);
        self.last_sound_step = Some(step);
        crossed
    }

    pub fn reset_route(&mut self) {
        self.volume_api.reset_route();
    }

    pub fn source(&self, bt_connected: bool, airplay_active: bool) -> VolumeSource {
        if bt_connected {
            VolumeSource::Bluetooth
        } else if airplay_active {
            VolumeSource::AirPlay
        } else {
            VolumeSource::Local
        }
    }

    /// Apply volume to active route. BT uses AVRCP `SetVolume`; otherwise
    /// `master`. Local `mus_volume` is persisted only for local source.
    pub async fn apply_volume(
        &mut self,
        pct: u32,
        bt_connected: bool,
        airplay_active: bool,
        bt_cmds: Option<&BtHandle>,
        cfg: &Config,
    ) {
        let source = self.source(bt_connected, airplay_active);
        if bt_connected {
            if let Some(bt) = bt_cmds
                && bt.try_set_volume(pct).is_err()
            {
                tracing::debug!(pct, "BT volume command queue full; skipping frame");
            }
        } else {
            self.volume_api.set_master_pct(pct).await;
        }
        if source.persists_mus_volume()
            && let Err(e) = crate::config::save_mus_volume(cfg, pct)
        {
            tracing::warn!(error = %e, "cannot persist mus_volume");
        }
    }
}
