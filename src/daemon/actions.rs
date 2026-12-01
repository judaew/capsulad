//! Behavior table (spec 16.2) and the stock asset registry.
//!
//! Animation names are exact and case-sensitive:
//! `volume`, `volume_mute`, `pause_track`, `start_track`, `next_track`,
//! `prev_track`, `BT_intro`, `BT_waiting`, `BT_connected`, `BT_disconnected`,
//! `listening_start`, `mic_on`, `mic_off`, plus the assistant's
//! `listening` (RMS-driven) and `listening_error` effects.
//! Missing/corrupt assets only disable the respective effect with a warning
//! (spec 16.2 tail).

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::Arc;

use crate::anim::model::Animation;
use crate::anim::parser::parse_file;
use crate::config::Config;

/// 13 behavior-table animations + 3 assistant animations.
pub const BEHAVIOR_ANIMATIONS: [&str; 16] = [
    "volume",
    "volume_mute",
    "pause_track",
    "start_track",
    "next_track",
    "prev_track",
    "BT_intro",
    "BT_waiting",
    "BT_connected",
    "BT_disconnected",
    "listening_start",
    "mic_on",
    "mic_off",
    // Assistant: RMS-driven while listening/speaking, looped thinking, one-shot error.
    "listening",
    "listening_error",
    // Assistant: looped while NIM is thinking.
    "thinking_loop",
];

/// The 8 behavior-table sounds (file names, spec 16.2/11.5).
pub const SND_BT_INTRO: &str = "SPKR_26.opus";
pub const SND_BT_WAITING: &str = "bluetooth_waiting.flac";
pub const SND_BT_CONNECTED: &str = "07_bluetooth_connected.flac";
pub const SND_BT_DISCONNECTED: &str = "08_bluetooth_disconnected.flac";
pub const SND_VOLUME_TOUCH: &str = "13_volume_touch.flac";
pub const SND_LISTENING_START: &str = "03_listening_start_touch.flac";
pub const SND_MIC_ON: &str = "06_mic_off_to_mic_on.flac";
pub const SND_MIC_OFF: &str = "05_mic_on_to_mic_off.flac";

#[derive(Debug, Default)]
pub struct Assets {
    pub anims: HashMap<&'static str, Arc<Animation>>,
    sounds: HashSet<String>,
}

impl Assets {
    /// Load all 16 animations (13 behavior-table + 3 assistant) at startup;
    /// missing ones produce warnings and
    /// remain absent (spec 16.2).
    pub fn load(cfg: &Config) -> Assets {
        let mut anims = HashMap::new();
        for name in BEHAVIOR_ANIMATIONS {
            let path = Path::new(&cfg.asset_dir)
                .join("led")
                .join(format!("{name}.json"));
            match parse_file(&path) {
                Ok(anim) => {
                    anims.insert(name, Arc::new(anim));
                }
                Err(e) => {
                    tracing::warn!(animation = name, error = %e, "stock animation unavailable");
                }
            }
        }
        Assets {
            anims,
            sounds: list_sounds(&cfg.asset_dir),
        }
    }

    pub fn anim(&self, name: &str) -> Option<Arc<Animation>> {
        self.anims.get(name).cloned()
    }

    pub fn has_sound(&self, name: &str) -> bool {
        if self.sounds.contains(name) {
            true
        } else {
            tracing::warn!(sound = name, "stock sound missing");
            false
        }
    }
}

fn list_sounds(dir: &Path) -> HashSet<String> {
    let mut sounds = HashSet::new();
    if let Ok(rd) = std::fs::read_dir(dir) {
        for entry in rd.flatten() {
            let is_file = entry.file_type().is_ok_and(|t| t.is_file());
            if is_file {
                sounds.insert(entry.file_name().to_string_lossy().into_owned());
            }
        }
    }
    sounds
}
