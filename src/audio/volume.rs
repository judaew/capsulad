//! PulseAudio sink-volume control.
//!
//! The output stream (`PulseSimple`) stays independent from sink volume.
//! Currently this uses the PulseAudio `pactl` CLI as an internal backend;
//! callers never spawn it or see `pactl_available`. A native `libpulse`
//! backend can replace this module without changing `VolumeApi`.

/// Encapsulated sink-volume state. `master` sink volume is separate from
/// `mus_volume`, `sys_volume`, source volume and AVRCP.
#[derive(Debug)]
pub struct VolumeApi {
    pulse: PulseVolume,
}

impl Default for VolumeApi {
    fn default() -> Self {
        Self::new()
    }
}

impl VolumeApi {
    pub fn new() -> Self {
        VolumeApi {
            pulse: PulseVolume::new(),
        }
    }

    /// Apply `master` sink volume in `0..100`.
    pub async fn set_master_pct(&mut self, pct: u32) {
        self.pulse.set_master_pct(pct).await;
    }

    /// Reset cached route state, e.g. after Bluetooth connect/disconnect.
    pub fn reset_route(&mut self) {
        self.pulse.reset_route();
    }
}

#[derive(Debug)]
pub struct PulseVolume {
    available: bool,
    last_applied: Option<u32>,
}

impl Default for PulseVolume {
    fn default() -> Self {
        Self::new()
    }
}

impl PulseVolume {
    pub fn new() -> Self {
        PulseVolume {
            available: true,
            last_applied: None,
        }
    }

    pub fn reset_route(&mut self) {
        self.last_applied = None;
    }

    /// `pactl set-sink-volume @DEFAULT_SINK@ N%` (spec 12.6).
    ///
    /// No shell, clamped `0..100`, exit status checked, errors logged but
    /// never fatal; missing/failed `pactl` degrades to volume-unavailable.
    pub async fn set_master_pct(&mut self, pct: u32) {
        let pct = pct.clamp(0, 100);
        if !self.available || self.last_applied == Some(pct) {
            return;
        }
        match tokio::process::Command::new("pactl")
            .args(["set-sink-volume", "@DEFAULT_SINK@", &format!("{pct}%")])
            .output()
            .await
        {
            Ok(out) if out.status.success() => {
                self.last_applied = Some(pct);
            }
            Ok(out) => {
                self.last_applied = None;
                let stderr = String::from_utf8_lossy(&out.stderr);
                if stderr.contains("No such file or directory") || stderr.contains("not found") {
                    tracing::warn!("volume control unavailable (pactl failed)");
                    self.available = false;
                } else {
                    tracing::warn!(%stderr, "pactl set-sink-volume failed");
                }
            }
            Err(e) => {
                self.last_applied = None;
                tracing::warn!(error = %e, "volume control unavailable (pactl missing?)");
                self.available = false;
            }
        }
    }
}

/// Which source changed volume. Only local `mus_volume` changes are persisted.
/// Bluetooth/AVRCP and AirPlay/AP1 source volume belongs to the source; cast
/// or other memory-only sources are not written to `mus_volume`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum VolumeSource {
    Local,
    Gesture,
    Assistant,
    Bluetooth,
    AirPlay,
    Cast,
    System,
}

impl VolumeSource {
    pub const fn persists_mus_volume(self) -> bool {
        matches!(
            self,
            VolumeSource::Local | VolumeSource::Gesture | VolumeSource::Assistant
        )
    }
}
