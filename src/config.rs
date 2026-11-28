//! Configuration: defaults -> `/data/capsula/config/capsulad.conf` -> a small
//! whitelist of environment variables, simple `key=value` parsing without
//! shell evaluation (spec 8.2/8.4).
//!
//! Only these env overrides remain: `CAPSULA_CONFIG_FILE`, `CAPSULA_LOG`,
//! `CAPSULA_GAMMA`, `CAPSULA_BT_AUTO_POWER`, `CAPSULA_LED_DRY`. All other
//! settings belong in the config file.
//!
//! Volume is split in two (2026-11-23):
//! - `sys_volume` — fixed level for short UI sounds (BT connect, mic, pairing).
//!   Read from `/data/capsula/config/sys_volume`, default 40. Edit that file
//!   over adb/vi; it is never changed by touch or by AVRCP absolute volume.
//! - `mus_volume` — in-memory level for local music and A2DP PCM. The rotate
//!   gesture owns it only while no BT source is connected; with a BT source,
//!   AVRCP absolute volume is authoritative. Never persisted: the BT source
//!   remembers its own volume.

use std::collections::BTreeMap;
use std::fmt;
use std::path::PathBuf;

use crate::audio::a2dp::AAC_MAX_BITRATE_KBPS;
use crate::error::{CapError, CapResult};

/// All runtime-tunable knobs. Field order mirrors the spec 8.4 table.
/// Direction/geometry values (LED ring orientation, rotate CW/CCW sign, mic
/// polarity) are device-verified constants in the code, NOT config knobs
/// (user decision 2026-11-20: "directions are recorded directly in code").
#[derive(Debug, Clone)]
pub struct Config {
    /// `true` = gamma 2.2 DISABLED; default: apply gamma.
    /// One of the few settings still overridable by env (`CAPSULA_GAMMA`).
    pub gamma_disabled: bool,
    pub led_dry: bool,
    pub led_sysfs: PathBuf,
    pub input_dir: PathBuf,
    pub tap_ms: u64,
    pub long_ms: u64,
    /// Window after a tap in which the next tap continues the series.
    /// 700 ms: raw captures gave 256..372 ms for deliberate fast series, but
    /// a live double tap on the device was 559 ms start-to-start (542 ms
    /// release-to-press); 400 ms split it into two single taps, so `play` never
    /// fired (device report 2026-11-24, olivine).
    pub double_ms: u64,
    /// Swipe chord: a percentage of panel radius, plus a fixed px floor.
    /// A physical 2 cm floor always applies on top (see `touch::gestures`).
    pub swipe_pct: f64,
    pub swipe_min_px: f64,
    /// Angular sweep needed to enter the rotate stream (degrees).
    pub rot_min_deg: f64,
    pub rot_step_deg: f64,
    /// Contacts shorter than this are panel noise (5 ms from captures: real
    /// taps start at 8 ms); 0 disables the filter.
    pub tap_noise_ms: u64,
    /// Initial in-memory music volume (never persisted).
    pub mus_volume_default: u32,
    /// Fallback when the sys_volume file is missing/invalid.
    pub sys_volume_default: u32,
    /// Degrees of rotation that span 0..100% (720 = two full turns).
    pub volume_deg_per_percent: f64,
    pub volume_update_ms: u64,
    pub volume_led_off_ms: u64,
    pub pairing_timeout_s: u64,
    /// Overridable by env (`CAPSULA_BT_AUTO_POWER`).
    pub bt_auto_power: bool,
    pub asset_dir: PathBuf,
    pub data_dir: PathBuf,
    /// Maximum AAC bit rate advertised to A2DP sources (kbps).
    /// 0 means the bit rate is unknown (no explicit ceiling).
    pub a2dp_aac_max_bitrate_kbps: u32,
    /// PulseAudio playback buffering for the A2DP AAC stream (milliseconds).
    pub a2dp_pa_tlength_ms: u32,
    pub a2dp_pa_prebuf_ms: u32,
    pub a2dp_pa_minreq_ms: u32,
    /// AirPlay 1 (RAOP) receiver.
    pub airplay_enabled: bool,
    pub airplay_name: String,
    pub airplay_port: u16,
    pub airplay_pa_tlength_ms: u32,
    pub airplay_pa_prebuf_ms: u32,
    pub airplay_pa_minreq_ms: u32,
    pub lib_pulse_simple: String,
    pub lib_pulse: String,
    pub config_file: PathBuf,

    /// Voice assistant (long_press). Secrets are NOT here: they live in
    /// `/data/capsula/config/assistant.env`, mode 0600 (docs/assistant.md).
    pub assistant_enabled: bool,
    /// Empty = derive from `data_dir/config/assistant.env`.
    pub assistant_env_path: PathBuf,
    /// Editable system prompt. Empty = derive from
    /// `data_dir/config/assistant_prompt.txt`.
    pub assistant_prompt_file: PathBuf,
    pub assistant_stt_url: String,
    pub assistant_stt_model: String,
    /// Deepgram STT recognition language (`en` by default).
    pub assistant_stt_language: String,
    /// OpenAI-compatible chat endpoint (DeepSeek by default).
    pub assistant_llm_url: String,
    pub assistant_llm_model: String,
    pub assistant_tts_url: String,
    pub assistant_tts_model: String,
    /// AEC/beamformed Pulse source used for STT (`speex` on the device).
    pub assistant_mic_source: String,
    /// Fixed-volume sink for the spoken answer (same one UI sounds use).
    pub assistant_sink: String,
    pub assistant_max_record_s: u64,
    pub assistant_stt_timeout_s: u64,
    pub assistant_llm_timeout_s: u64,
    pub assistant_tts_timeout_s: u64,
    pub assistant_history_pairs: usize,
    pub assistant_history_idle_min: u64,
    /// Absolute RMS floor for local VAD speech detection.
    pub assistant_vad_threshold: f64,
    /// Trailing pause that ends an utterance after speech was detected.
    pub assistant_silence_ms: u64,
    /// Minimum time the mic stays open after a trigger or a follow-up re-arm.
    /// The VAD never closes an utterance before this window elapsed.
    pub assistant_min_listen_ms: u64,
    /// Give up with `NoSpeech` if nothing crosses the gate in this time.
    /// Without it a silent long_press would wait for the full 120 s cap.
    pub assistant_speech_timeout_ms: u64,
    /// After a spoken answer, listen again without a new long_press.
    pub assistant_followup: bool,
    /// Short gap after TTS before the follow-up recorder starts (speaker tail).
    pub assistant_followup_gap_ms: u64,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            gamma_disabled: false,
            led_dry: false,
            led_sysfs: PathBuf::from("/sys/class/leds"),
            input_dir: PathBuf::from("/dev/input"),
            tap_ms: 350,
            long_ms: 700,
            double_ms: 700,
            swipe_pct: 30.0,
            swipe_min_px: 15.0,
            rot_min_deg: 90.0,
            rot_step_deg: 15.0,
            tap_noise_ms: 5,
            mus_volume_default: 40,
            sys_volume_default: 40,
            volume_deg_per_percent: 7.2,
            volume_update_ms: 50,
            volume_led_off_ms: 2000,
            pairing_timeout_s: 120,
            bt_auto_power: true,
            asset_dir: PathBuf::from("/usr/share/voice-agent"),
            data_dir: PathBuf::from("/data/capsula"),
            // Apple lists a concrete AAC bit rate for iOS devices instead of
            // leaving the A2DP field at 0; 240 kbps is our matching default.
            a2dp_aac_max_bitrate_kbps: 240,
            a2dp_pa_tlength_ms: 160,
            a2dp_pa_prebuf_ms: 80,
            a2dp_pa_minreq_ms: 40,
            airplay_enabled: true,
            airplay_name: "Capsula".into(),
            airplay_port: 5000,
            airplay_pa_tlength_ms: 120,
            airplay_pa_prebuf_ms: 60,
            airplay_pa_minreq_ms: 20,
            lib_pulse_simple: "libpulse-simple.so.0".into(),
            lib_pulse: "libpulse.so.0".into(),
            config_file: PathBuf::from("/data/capsula/config/capsulad.conf"),
            assistant_enabled: true,
            assistant_env_path: PathBuf::new(),
            assistant_prompt_file: PathBuf::from("/data/capsula/config/assistant_prompt.txt"),
            assistant_stt_url: "https://api.deepgram.com/v1/listen".into(),
            assistant_stt_model: "nova-3".into(),
            assistant_stt_language: "en".into(),
            assistant_llm_url: "https://api.deepseek.com/chat/completions".into(),
            assistant_llm_model: "deepseek-flash".into(),
            assistant_tts_url: "https://api.deepgram.com/v2/speak".into(),
            assistant_tts_model: "flux-hannah-en".into(),
            assistant_mic_source: "speex".into(),
            assistant_sink: "awsm_sink".into(),
            assistant_max_record_s: 120,
            assistant_stt_timeout_s: 30,
            assistant_llm_timeout_s: 30,
            assistant_tts_timeout_s: 60,
            assistant_history_pairs: 8,
            assistant_history_idle_min: 15,
            assistant_vad_threshold: 0.02,
            assistant_silence_ms: 2500,
            assistant_min_listen_ms: 6000,
            assistant_speech_timeout_ms: 6000,
            assistant_followup: true,
            assistant_followup_gap_ms: 200,
        }
    }
}

impl fmt::Display for Config {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut kv = BTreeMap::new();
        macro_rules! put {
            ($name:expr, $val:expr) => {
                kv.insert($name.to_string(), $val.to_string());
            };
        }
        put!("CAPSULA_GAMMA", u8::from(self.gamma_disabled));
        put!("CAPSULA_LED_DRY", u8::from(self.led_dry));
        put!("CAPSULA_LED_SYSFS", self.led_sysfs.display());
        put!("CAPSULA_INPUT_DIR", self.input_dir.display());
        put!("CAPSULA_TAP_MS", self.tap_ms);
        put!("CAPSULA_LONG_MS", self.long_ms);
        put!("CAPSULA_DOUBLE_MS", self.double_ms);
        put!("CAPSULA_SWIPE_PCT", self.swipe_pct);
        put!("CAPSULA_SWIPE_MIN_PX", self.swipe_min_px);
        put!("CAPSULA_ROT_MIN_DEG", self.rot_min_deg);
        put!("CAPSULA_ROT_STEP_DEG", self.rot_step_deg);
        put!("CAPSULA_TAP_NOISE_MS", self.tap_noise_ms);
        put!("CAPSULA_MUS_VOLUME_DEFAULT", self.mus_volume_default);
        put!("CAPSULA_SYS_VOLUME_DEFAULT", self.sys_volume_default);
        put!(
            "CAPSULA_VOLUME_DEG_PER_PERCENT",
            self.volume_deg_per_percent
        );
        put!("CAPSULA_VOLUME_UPDATE_MS", self.volume_update_ms);
        put!("CAPSULA_VOLUME_LED_OFF_MS", self.volume_led_off_ms);
        put!("CAPSULA_PAIRING_TIMEOUT", self.pairing_timeout_s);
        put!("CAPSULA_BT_AUTO_POWER", u8::from(self.bt_auto_power));
        put!("CAPSULA_ASSET_DIR", self.asset_dir.display());
        put!("CAPSULA_DATA_DIR", self.data_dir.display());
        put!(
            "CAPSULA_A2DP_AAC_MAX_BITRATE_KBPS",
            self.a2dp_aac_max_bitrate_kbps
        );
        put!("CAPSULA_A2DP_PA_TLENGTH_MS", self.a2dp_pa_tlength_ms);
        put!("CAPSULA_A2DP_PA_PREBUF_MS", self.a2dp_pa_prebuf_ms);
        put!("CAPSULA_A2DP_PA_MINREQ_MS", self.a2dp_pa_minreq_ms);
        put!("CAPSULA_AIRPLAY_ENABLED", u8::from(self.airplay_enabled));
        put!("CAPSULA_AIRPLAY_NAME", &self.airplay_name);
        put!("CAPSULA_AIRPLAY_PORT", self.airplay_port);
        put!(
            "CAPSULA_AIRPLAY_PA_TLENGTH_MS",
            self.airplay_pa_tlength_ms
        );
        put!(
            "CAPSULA_AIRPLAY_PA_PREBUF_MS",
            self.airplay_pa_prebuf_ms
        );
        put!(
            "CAPSULA_AIRPLAY_PA_MINREQ_MS",
            self.airplay_pa_minreq_ms
        );
        put!("CAPSULA_LIB_PULSE_SIMPLE", &self.lib_pulse_simple);
        put!("CAPSULA_LIB_PULSE", &self.lib_pulse);
        put!(
            "CAPSULA_ASSISTANT_ENABLED",
            u8::from(self.assistant_enabled)
        );
        put!("CAPSULA_ASSISTANT_ENV", self.assistant_env_path.display());
        put!(
            "CAPSULA_ASSISTANT_PROMPT_FILE",
            self.assistant_prompt_file().display()
        );
        put!("CAPSULA_ASSISTANT_STT_URL", &self.assistant_stt_url);
        put!("CAPSULA_ASSISTANT_STT_MODEL", &self.assistant_stt_model);
        put!(
            "CAPSULA_ASSISTANT_STT_LANGUAGE",
            &self.assistant_stt_language
        );
        put!("CAPSULA_ASSISTANT_LLM_URL", &self.assistant_llm_url);
        put!("CAPSULA_ASSISTANT_LLM_MODEL", &self.assistant_llm_model);
        put!("CAPSULA_ASSISTANT_TTS_URL", &self.assistant_tts_url);
        put!("CAPSULA_ASSISTANT_TTS_MODEL", &self.assistant_tts_model);
        put!("CAPSULA_ASSISTANT_MIC_SOURCE", &self.assistant_mic_source);
        put!("CAPSULA_ASSISTANT_SINK", &self.assistant_sink);
        put!(
            "CAPSULA_ASSISTANT_MAX_RECORD_S",
            self.assistant_max_record_s
        );
        put!(
            "CAPSULA_ASSISTANT_STT_TIMEOUT_S",
            self.assistant_stt_timeout_s
        );
        put!(
            "CAPSULA_ASSISTANT_LLM_TIMEOUT_S",
            self.assistant_llm_timeout_s
        );
        put!(
            "CAPSULA_ASSISTANT_TTS_TIMEOUT_S",
            self.assistant_tts_timeout_s
        );
        put!(
            "CAPSULA_ASSISTANT_HISTORY_PAIRS",
            self.assistant_history_pairs
        );
        put!(
            "CAPSULA_ASSISTANT_HISTORY_IDLE_MIN",
            self.assistant_history_idle_min
        );
        put!(
            "CAPSULA_ASSISTANT_VAD_THRESHOLD",
            self.assistant_vad_threshold
        );
        put!("CAPSULA_ASSISTANT_SILENCE_MS", self.assistant_silence_ms);
        put!(
            "CAPSULA_ASSISTANT_MIN_LISTEN_MS",
            self.assistant_min_listen_ms
        );
        put!(
            "CAPSULA_ASSISTANT_SPEECH_TIMEOUT_MS",
            self.assistant_speech_timeout_ms
        );
        put!("CAPSULA_ASSISTANT_FOLLOWUP", self.assistant_followup);
        put!(
            "CAPSULA_ASSISTANT_FOLLOWUP_GAP_MS",
            self.assistant_followup_gap_ms
        );
        for (k, v) in kv {
            writeln!(f, "{k}={v}")?;
        }
        Ok(())
    }
}

/// The only environment variables allowed to override config-file values.
/// `CAPSULA_CONFIG_FILE` is consumed in [`Config::load`]; `CAPSULA_LOG` is
/// consumed by the logging setup; the rest are mapped through [`apply_key`].
const ENV_OVERRIDES: &[&str] = &[
    "CAPSULA_CONFIG_FILE",
    "CAPSULA_LOG",
    "CAPSULA_GAMMA",
    "CAPSULA_BT_AUTO_POWER",
    "CAPSULA_LED_DRY",
];

/// Keys accepted in the config file / env mapping to `Config` fields.
fn apply_key(cfg: &mut Config, key: &str, value: &str, source: &str) -> Result<(), String> {
    fn parse_u64(key: &str, v: &str) -> Result<u64, String> {
        v.trim()
            .parse::<u64>()
            .map_err(|_| format!("{key}: expected unsigned integer, got '{v}'"))
    }
    fn parse_u32(key: &str, v: &str) -> Result<u32, String> {
        let n = parse_u64(key, v)?;
        u32::try_from(n).map_err(|_| format!("{key}: value out of u32 range"))
    }
    fn parse_u16(key: &str, v: &str) -> Result<u16, String> {
        let n = parse_u64(key, v)?;
        u16::try_from(n).map_err(|_| format!("{key}: value out of u16 range"))
    }
    fn parse_usize(key: &str, v: &str) -> Result<usize, String> {
        let n = parse_u64(key, v)?;
        usize::try_from(n).map_err(|_| format!("{key}: value out of usize range"))
    }
    fn parse_f64(key: &str, v: &str) -> Result<f64, String> {
        let n = v
            .trim()
            .parse::<f64>()
            .map_err(|_| format!("{key}: expected number, got '{v}'"))?;
        if !n.is_finite() {
            return Err(format!("{key}: expected finite number, got '{v}'"));
        }
        Ok(n)
    }
    fn parse_bool01(key: &str, v: &str) -> Result<bool, String> {
        match v.trim() {
            "1" | "true" | "yes" | "on" => Ok(true),
            "0" | "false" | "no" | "off" => Ok(false),
            _ => Err(format!("{key}: expected 0/1, got '{v}'")),
        }
    }
    let v = value.trim();
    match key {
        "CAPSULA_GAMMA" => cfg.gamma_disabled = parse_bool01(key, v)?,
        "CAPSULA_LED_DRY" => cfg.led_dry = parse_bool01(key, v)?,
        "CAPSULA_LED_SYSFS" => cfg.led_sysfs = PathBuf::from(v),
        "CAPSULA_INPUT_DIR" => cfg.input_dir = PathBuf::from(v),
        "CAPSULA_TAP_MS" => cfg.tap_ms = parse_u64(key, v)?,
        "CAPSULA_LONG_MS" => cfg.long_ms = parse_u64(key, v)?,
        "CAPSULA_DOUBLE_MS" => cfg.double_ms = parse_u64(key, v)?,
        "CAPSULA_SWIPE_PCT" => cfg.swipe_pct = parse_f64(key, v)?,
        "CAPSULA_SWIPE_MIN_PX" => cfg.swipe_min_px = parse_f64(key, v)?,
        "CAPSULA_ROT_MIN_DEG" => cfg.rot_min_deg = parse_f64(key, v)?,
        "CAPSULA_ROT_STEP_DEG" => cfg.rot_step_deg = parse_f64(key, v)?,
        "CAPSULA_TAP_NOISE_MS" => cfg.tap_noise_ms = parse_u64(key, v)?,
        "CAPSULA_MUS_VOLUME_DEFAULT" => cfg.mus_volume_default = parse_u32(key, v)?,
        "CAPSULA_SYS_VOLUME_DEFAULT" => cfg.sys_volume_default = parse_u32(key, v)?,
        "CAPSULA_VOLUME_DEG_PER_PERCENT" => cfg.volume_deg_per_percent = parse_f64(key, v)?,
        "CAPSULA_VOLUME_UPDATE_MS" => cfg.volume_update_ms = parse_u64(key, v)?,
        "CAPSULA_VOLUME_LED_OFF_MS" => cfg.volume_led_off_ms = parse_u64(key, v)?,
        "CAPSULA_PAIRING_TIMEOUT" => cfg.pairing_timeout_s = parse_u64(key, v)?,
        "CAPSULA_BT_AUTO_POWER" => cfg.bt_auto_power = parse_bool01(key, v)?,
        "CAPSULA_ASSET_DIR" => cfg.asset_dir = PathBuf::from(v),
        "CAPSULA_DATA_DIR" => cfg.data_dir = PathBuf::from(v),
        "CAPSULA_A2DP_AAC_MAX_BITRATE_KBPS" => cfg.a2dp_aac_max_bitrate_kbps = parse_u32(key, v)?,
        "CAPSULA_A2DP_PA_TLENGTH_MS" => cfg.a2dp_pa_tlength_ms = parse_u32(key, v)?,
        "CAPSULA_A2DP_PA_PREBUF_MS" => cfg.a2dp_pa_prebuf_ms = parse_u32(key, v)?,
        "CAPSULA_A2DP_PA_MINREQ_MS" => cfg.a2dp_pa_minreq_ms = parse_u32(key, v)?,
        "CAPSULA_AIRPLAY_ENABLED" => cfg.airplay_enabled = parse_bool01(key, v)?,
        "CAPSULA_AIRPLAY_NAME" => cfg.airplay_name = v.to_string(),
        "CAPSULA_AIRPLAY_PORT" => cfg.airplay_port = parse_u16(key, v)?,
        "CAPSULA_AIRPLAY_PA_TLENGTH_MS" => cfg.airplay_pa_tlength_ms = parse_u32(key, v)?,
        "CAPSULA_AIRPLAY_PA_PREBUF_MS" => cfg.airplay_pa_prebuf_ms = parse_u32(key, v)?,
        "CAPSULA_AIRPLAY_PA_MINREQ_MS" => cfg.airplay_pa_minreq_ms = parse_u32(key, v)?,
        "CAPSULA_LIB_PULSE_SIMPLE" => cfg.lib_pulse_simple = v.to_string(),
        "CAPSULA_LIB_PULSE" => cfg.lib_pulse = v.to_string(),
        "CAPSULA_ASSISTANT_ENABLED" => cfg.assistant_enabled = parse_bool01(key, v)?,
        "CAPSULA_ASSISTANT_ENV" => cfg.assistant_env_path = PathBuf::from(v),
        "CAPSULA_ASSISTANT_PROMPT_FILE" => cfg.assistant_prompt_file = PathBuf::from(v),
        "CAPSULA_ASSISTANT_STT_URL" => cfg.assistant_stt_url = v.to_string(),
        "CAPSULA_ASSISTANT_STT_MODEL" => cfg.assistant_stt_model = v.to_string(),
        "CAPSULA_ASSISTANT_STT_LANGUAGE" => cfg.assistant_stt_language = v.to_string(),
        "CAPSULA_ASSISTANT_LLM_URL" => cfg.assistant_llm_url = v.to_string(),
        "CAPSULA_ASSISTANT_LLM_MODEL" => cfg.assistant_llm_model = v.to_string(),
        "CAPSULA_ASSISTANT_TTS_URL" => cfg.assistant_tts_url = v.to_string(),
        "CAPSULA_ASSISTANT_TTS_MODEL" => cfg.assistant_tts_model = v.to_string(),
        "CAPSULA_ASSISTANT_MIC_SOURCE" => cfg.assistant_mic_source = v.to_string(),
        "CAPSULA_ASSISTANT_SINK" => cfg.assistant_sink = v.to_string(),
        "CAPSULA_ASSISTANT_MAX_RECORD_S" => cfg.assistant_max_record_s = parse_u64(key, v)?,
        "CAPSULA_ASSISTANT_STT_TIMEOUT_S" => cfg.assistant_stt_timeout_s = parse_u64(key, v)?,
        "CAPSULA_ASSISTANT_LLM_TIMEOUT_S" => cfg.assistant_llm_timeout_s = parse_u64(key, v)?,
        "CAPSULA_ASSISTANT_TTS_TIMEOUT_S" => cfg.assistant_tts_timeout_s = parse_u64(key, v)?,
        "CAPSULA_ASSISTANT_HISTORY_PAIRS" => cfg.assistant_history_pairs = parse_usize(key, v)?,
        "CAPSULA_ASSISTANT_HISTORY_IDLE_MIN" => cfg.assistant_history_idle_min = parse_u64(key, v)?,
        "CAPSULA_ASSISTANT_VAD_THRESHOLD" => cfg.assistant_vad_threshold = parse_f64(key, v)?,
        "CAPSULA_ASSISTANT_SILENCE_MS" => cfg.assistant_silence_ms = parse_u64(key, v)?,
        "CAPSULA_ASSISTANT_MIN_LISTEN_MS" => cfg.assistant_min_listen_ms = parse_u64(key, v)?,
        "CAPSULA_ASSISTANT_SPEECH_TIMEOUT_MS" => {
            cfg.assistant_speech_timeout_ms = parse_u64(key, v)?
        }
        "CAPSULA_ASSISTANT_FOLLOWUP" => cfg.assistant_followup = parse_bool01(key, v)?,
        "CAPSULA_ASSISTANT_FOLLOWUP_GAP_MS" => cfg.assistant_followup_gap_ms = parse_u64(key, v)?,
        _ => {
            return Err(format!("unknown key '{key}' from {source}"));
        }
    }
    Ok(())
}

impl Config {
    /// Load config: defaults -> config file -> whitelisted environment.
    /// Invalid values are logged and ignored (safe defaults stay).
    ///
    /// Env overrides are intentionally limited to service/debug switches:
    /// `CAPSULA_CONFIG_FILE`, `CAPSULA_LOG`, `CAPSULA_GAMMA`,
    /// `CAPSULA_BT_AUTO_POWER`, `CAPSULA_LED_DRY`. Everything else is
    /// config-file only.
    pub fn load() -> CapResult<Config> {
        Self::load_from(std::env::var_os("CAPSULA_CONFIG_FILE").map(PathBuf::from))
    }

    /// Testable variant with an explicit config file location override.
    pub fn load_from(config_override: Option<PathBuf>) -> CapResult<Config> {
        let mut cfg = Config::default();
        let path = config_override.unwrap_or_else(|| cfg.config_file.clone());

        match std::fs::read_to_string(&path) {
            Ok(text) => {
                for (lineno, raw) in text.lines().enumerate() {
                    let line = raw.trim();
                    if line.is_empty() || line.starts_with('#') {
                        continue;
                    }
                    let Some((k, v)) = line.split_once('=') else {
                        tracing::warn!(file = %path.display(), line = lineno + 1,
                            "config line without '=' ignored");
                        continue;
                    };
                    let k = k.trim();
                    if let Err(e) = apply_key(&mut cfg, k, v, "file") {
                        tracing::warn!(file = %path.display(), line = lineno + 1, "{e}");
                    }
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => {
                tracing::warn!(file = %path.display(), error = %e,
                    "config file unreadable; using defaults+env");
            }
        }

        for key in ENV_OVERRIDES {
            // Consumed before/elsewhere; not config keys.
            if *key == "CAPSULA_CONFIG_FILE" || *key == "CAPSULA_LOG" {
                continue;
            }
            let Ok(v) = std::env::var(key) else {
                continue;
            };
            if let Err(e) = apply_key(&mut cfg, key, &v, "env") {
                tracing::warn!(key, "{e}");
            }
        }

        cfg.validate()?;
        Ok(cfg)
    }

    /// Validate semantic ranges (spec 8.2: values checked at startup).
    pub fn validate(&self) -> CapResult<()> {
        if self.tap_ms == 0 || self.long_ms == 0 || self.double_ms == 0 {
            return Err(CapError::Config(
                "TAP_MS/LONG_MS/DOUBLE_MS must be > 0".into(),
            ));
        }
        if self.long_ms < self.tap_ms {
            return Err(CapError::Config("LONG_MS must be >= TAP_MS".into()));
        }
        if self.a2dp_aac_max_bitrate_kbps > AAC_MAX_BITRATE_KBPS {
            return Err(CapError::Config(format!(
                "A2DP_AAC_MAX_BITRATE_KBPS out of 0..{AAC_MAX_BITRATE_KBPS}"
            )));
        }
        if self.a2dp_pa_tlength_ms == 0
            || self.a2dp_pa_prebuf_ms == 0
            || self.a2dp_pa_minreq_ms == 0
        {
            return Err(CapError::Config(
                "A2DP_PA_TLENGTH_MS/PREBUF_MS/MINREQ_MS must be > 0".into(),
            ));
        }
        if self.airplay_name.trim().is_empty() {
            return Err(CapError::Config("AIRPLAY_NAME must not be empty".into()));
        }
        if self.airplay_port == 0 {
            return Err(CapError::Config("AIRPLAY_PORT out of 1..65535".into()));
        }
        if self.airplay_pa_tlength_ms == 0
            || self.airplay_pa_prebuf_ms == 0
            || self.airplay_pa_minreq_ms == 0
        {
            return Err(CapError::Config(
                "AIRPLAY_PA_TLENGTH_MS/PREBUF_MS/MINREQ_MS must be > 0".into(),
            ));
        }
        if !(0.05..=360.0).contains(&self.volume_deg_per_percent) {
            return Err(CapError::Config(
                "VOLUME_DEG_PER_PERCENT out of 0.05..360".into(),
            ));
        }
        if !(10.0..=180.0).contains(&self.rot_min_deg) {
            return Err(CapError::Config("ROT_MIN_DEG out of 10..180".into()));
        }
        if self.mus_volume_default > 100 || self.sys_volume_default > 100 {
            return Err(CapError::Config(
                "MUS/SYS_VOLUME_DEFAULT out of 0..100".into(),
            ));
        }
        if self.assistant_llm_url.trim().is_empty()
            || self.assistant_llm_model.trim().is_empty()
            || self.assistant_stt_language.trim().is_empty()
            || self.assistant_stt_model.trim().is_empty()
            || self.assistant_tts_model.trim().is_empty()
        {
            return Err(CapError::Config(
                "ASSISTANT_STT_LANGUAGE / STT_MODEL / LLM_URL / LLM_MODEL / TTS_MODEL \
                 must not be empty"
                    .into(),
            ));
        }
        if self.assistant_max_record_s == 0 || self.assistant_max_record_s > 600 {
            return Err(CapError::Config(
                "ASSISTANT_MAX_RECORD_S out of 1..600".into(),
            ));
        }
        if self.assistant_min_listen_ms > 60_000 {
            return Err(CapError::Config(
                "ASSISTANT_MIN_LISTEN_MS out of 0..60000".into(),
            ));
        }
        if self.assistant_followup_gap_ms > 2000 {
            return Err(CapError::Config(
                "ASSISTANT_FOLLOWUP_GAP_MS out of 0..2000".into(),
            ));
        }
        if !(0.001..=0.5).contains(&self.assistant_vad_threshold) {
            return Err(CapError::Config(
                "ASSISTANT_VAD_THRESHOLD out of 0.001..0.5".into(),
            ));
        }
        if self.assistant_history_pairs == 0 || self.assistant_history_pairs > 64 {
            return Err(CapError::Config(
                "ASSISTANT_HISTORY_PAIRS out of 1..64".into(),
            ));
        }
        Ok(())
    }

    pub fn asset_path(&self, rel: &str) -> PathBuf {
        self.asset_dir.join(rel)
    }

    /// Editable system-sounds volume file. The operator can change it at any
    /// time with `adb shell vi /data/capsula/config/sys_volume`; the sounds
    /// lane re-reads it for every UI sound, so no daemon restart is needed.
    pub fn sys_volume_file(&self) -> PathBuf {
        self.data_dir.join("config").join("sys_volume")
    }

    /// Secret file for the assistant. Never commit it; the daemon only reads.
    pub fn assistant_env_file(&self) -> PathBuf {
        if self.assistant_env_path.as_os_str().is_empty() {
            self.data_dir.join("config").join("assistant.env")
        } else {
            self.assistant_env_path.clone()
        }
    }

    /// Editable, non-secret system prompt. Overridable by
    /// `CAPSULA_ASSISTANT_PROMPT_FILE`; an empty value follows `data_dir`.
    pub fn assistant_prompt_file(&self) -> PathBuf {
        if self.assistant_prompt_file.as_os_str().is_empty() {
            self.data_dir.join("config").join("assistant_prompt.txt")
        } else {
            self.assistant_prompt_file.clone()
        }
    }
}

/// Load the system-sounds volume. Music volume is deliberately NOT persisted:
/// the BT source remembers AVRCP volume, and touch changes stay in memory.
pub fn load_sys_volume(cfg: &Config) -> u32 {
    match std::fs::read_to_string(cfg.sys_volume_file()) {
        Ok(text) => match text.trim().parse::<i64>() {
            Ok(n) if (0..=100).contains(&n) => n as u32,
            Ok(n) => {
                tracing::warn!(value = n, file = %cfg.sys_volume_file().display(),
                    "sys_volume out of range; using default");
                cfg.sys_volume_default
            }
            Err(_) => {
                tracing::warn!(file = %cfg.sys_volume_file().display(),
                    "sys_volume file corrupted; using default");
                cfg.sys_volume_default
            }
        },
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            tracing::debug!(
                "sys_volume file missing; using default {}",
                cfg.sys_volume_default
            );
            cfg.sys_volume_default
        }
        Err(e) => {
            tracing::warn!(error = %e, "sys_volume file unreadable; using default");
            cfg.sys_volume_default
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_are_safe() {
        let cfg = Config::default();
        cfg.validate().unwrap();
        assert_eq!(cfg.mus_volume_default, 40);
        assert_eq!(cfg.sys_volume_default, 40);
        assert_eq!(cfg.double_ms, 700);
        assert_eq!(cfg.rot_min_deg, 90.0);
        assert_eq!(cfg.volume_deg_per_percent, 7.2);
        assert_eq!(cfg.pairing_timeout_s, 120);
        assert_eq!(
            cfg.config_file,
            PathBuf::from("/data/capsula/config/capsulad.conf")
        );
        assert_eq!(cfg.a2dp_aac_max_bitrate_kbps, 240);
        assert_eq!(cfg.a2dp_pa_tlength_ms, 160);
        assert_eq!(cfg.a2dp_pa_prebuf_ms, 80);
        assert_eq!(cfg.a2dp_pa_minreq_ms, 40);
        assert_eq!(cfg.assistant_stt_language, "en");
        assert_eq!(cfg.assistant_stt_model, "nova-3");
        assert_eq!(cfg.assistant_tts_model, "flux-hannah-en");
        assert_eq!(cfg.assistant_silence_ms, 2500);
        assert_eq!(cfg.assistant_min_listen_ms, 6000);
        assert!(cfg.assistant_followup);
        assert_eq!(
            cfg.assistant_prompt_file(),
            PathBuf::from("/data/capsula/config/assistant_prompt.txt")
        );
        assert_eq!(
            cfg.assistant_llm_url,
            "https://api.deepseek.com/chat/completions"
        );
        assert_eq!(cfg.assistant_llm_model, "deepseek-flash");
    }

    #[test]
    fn file_overrides_defaults_but_env_whitelist_is_small() {
        let dir = std::env::temp_dir().join(format!("capsula-cfg-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let f = dir.join("capsulad.conf");
        std::fs::write(&f, "CAPSULA_TAP_MS=250\nCAPSULA_GAMMA=0\n").unwrap();

        unsafe { std::env::set_var("CAPSULA_TAP_MS", "111") };
        unsafe { std::env::set_var("CAPSULA_GAMMA", "1") };
        let cfg = Config::load_from(Some(f)).unwrap();
        unsafe { std::env::remove_var("CAPSULA_TAP_MS") };
        unsafe { std::env::remove_var("CAPSULA_GAMMA") };

        assert_eq!(cfg.tap_ms, 250, "non-whitelisted env must be ignored");
        assert!(cfg.gamma_disabled, "whitelisted env must apply");
    }

    #[test]
    fn retired_i2c_key_is_rejected() {
        let mut cfg = Config::default();
        for key in ["CAPSULA_I2C_DEVICE", "CAPSULA_I2C_ADDRESS"] {
            assert!(apply_key(&mut cfg, key, "0x5a", "test").is_err(), "{key}");
        }
    }

    #[test]
    fn assistant_prompt_file_can_be_overridden_or_derived() {
        let mut cfg = Config::default();
        apply_key(
            &mut cfg,
            "CAPSULA_ASSISTANT_PROMPT_FILE",
            "/tmp/custom_prompt.txt",
            "test",
        )
        .unwrap();
        assert_eq!(
            cfg.assistant_prompt_file(),
            PathBuf::from("/tmp/custom_prompt.txt")
        );

        cfg.assistant_prompt_file = PathBuf::new();
        cfg.data_dir = PathBuf::from("/custom-data");
        assert_eq!(
            cfg.assistant_prompt_file(),
            PathBuf::from("/custom-data/config/assistant_prompt.txt")
        );
    }

    #[test]
    fn retired_knobs_are_rejected() {
        // SBC/map/flip knobs were removed with the AAC data plane; an old
        // config file must not silently pretend they still do something.
        let mut cfg = Config::default();
        for key in [
            "CAPSULA_A2DP",
            "CAPSULA_LIB_SBC",
            "CAPSULA_SBC_MAX_BITPOOL",
            "CAPSULA_LIB_DBUS",
            "CAPSULA_MAP",
            "CAPSULA_ROT_FLIP",
            "CAPSULA_PULSE_BACKEND",
            "CAPSULA_VOLUME_DEFAULT",
        ] {
            assert!(apply_key(&mut cfg, key, "1", "test").is_err(), "{key}");
        }
    }

    #[test]
    fn invalid_values_rejected() {
        let mut cfg = Config::default();
        assert!(apply_key(&mut cfg, "CAPSULA_SYS_VOLUME_DEFAULT", "150", "test").is_ok());
        assert!(cfg.validate().is_err());
    }

    #[test]
    fn aac_max_bitrate_is_parsed_and_bounded() {
        let mut cfg = Config::default();
        apply_key(&mut cfg, "CAPSULA_A2DP_AAC_MAX_BITRATE_KBPS", "320", "test").unwrap();
        assert_eq!(cfg.a2dp_aac_max_bitrate_kbps, 320);
        cfg.validate().unwrap();

        apply_key(&mut cfg, "CAPSULA_A2DP_AAC_MAX_BITRATE_KBPS", "0", "test").unwrap();
        assert_eq!(cfg.a2dp_aac_max_bitrate_kbps, 0);
        cfg.validate().unwrap();

        apply_key(
            &mut cfg,
            "CAPSULA_A2DP_AAC_MAX_BITRATE_KBPS",
            &format!("{}", AAC_MAX_BITRATE_KBPS + 1),
            "test",
        )
        .unwrap();
        assert!(cfg.validate().is_err());
    }

    #[test]
    fn sys_volume_file_is_read_and_clamped() {
        let dir = std::env::temp_dir().join(format!("capsula-sysvol-test-{}", std::process::id()));
        let cfg_dir = dir.join("config");
        std::fs::create_dir_all(&cfg_dir).unwrap();
        let cfg = Config {
            data_dir: dir.clone(),
            ..Config::default()
        };
        assert_eq!(load_sys_volume(&cfg), 40, "missing file -> default");
        std::fs::write(cfg.sys_volume_file(), "65\n").unwrap();
        assert_eq!(load_sys_volume(&cfg), 65);
        std::fs::write(cfg.sys_volume_file(), "140\n").unwrap();
        assert_eq!(load_sys_volume(&cfg), 40, "out of range -> default");
        std::fs::remove_dir_all(dir).ok();
    }
}
