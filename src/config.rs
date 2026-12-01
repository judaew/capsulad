//! Configuration: defaults -> `/data/capsula/config/capsulad.conf` -> a small
//! whitelist of environment variables, simple `key=value` parsing without
//! shell evaluation (spec 8.2/8.4).
//!
//! Only these env overrides remain: `CAPSULA_CONFIG_FILE`, `CAPSULA_LOG`,
//! `CAPSULA_GAMMA`, `CAPSULA_BT_AUTO_POWER`, `CAPSULA_LED_DRY`. All other config
//! settings live in the config file as lowercase keys (e.g. `tap_ms`, `led_dry`).
//! settings belong in the config file.
//!
//! Volume is split in two (2026-11-23):
//! - `sys_volume` — fixed level for short UI sounds (BT connect, mic, pairing).
//!   Read from `/data/capsula/config/sys_volume`, default 40. Edit that file
//!   over adb/vi; it is never changed by touch or by AVRCP absolute volume.
//! - `mus_volume` — local music/A2DP baseline. Persisted locally in
//!   `/data/capsula/config/mus_volume`, default 40. BT/AVRCP and AirPlay/AP1
//!   source volume are not persisted: those sources own it; BT rotate uses
//!   AVRCP when connected. Cast/other sources can be memory-only. `sys_volume`
//!   remains independent.

use std::collections::BTreeMap;
use std::fmt;
use std::path::{Path, PathBuf};

use crate::audio::a2dp::AAC_MAX_BITRATE_KBPS;
use crate::error::{CapError, CapResult};

/// All runtime-tunable knobs. Field order mirrors the spec 8.4 table.
/// Direction/geometry values (LED ring orientation, rotate CW/CCW sign, mic
/// polarity) are device-verified constants in the code, NOT config knobs
/// (user decision 2026-11-20: "directions are recorded directly in code").
#[derive(Debug, Clone)]
pub struct Config {
    /// `true` = gamma 2.2 DISABLED; default: apply gamma.
    /// Overridable by env `CAPSULA_GAMMA` (config key: `gamma`).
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
    /// Overridable by env `CAPSULA_BT_AUTO_POWER` (config key: `bt_auto_power`).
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
    /// Home coordinates used when the model does not pass a location.
    /// Both zero means "not configured": no home weather is available.
    pub assistant_latitude: f64,
    pub assistant_longitude: f64,
    /// Open-Meteo forecast endpoint (no key required).
    pub assistant_weather_url: String,
    /// Open-Meteo geocoding endpoint, used when the model passes a city.
    pub assistant_weather_geocode_url: String,
    pub assistant_weather_timeout_s: u64,
    /// Background refresh in minutes; 0 disables the background cache.
    pub assistant_weather_refresh_min: u64,
    /// Forecast days to cache (0..16); Open-Meteo's hard limit is 16.
    pub assistant_weather_forecast_days: u8,
    /// Free streams for the supported voice channels.
    pub radio_jazz_mix1_url: String,
    pub radio_jazz_mix2_url: String,
    pub radio_jazz_dreams_url: String,
    /// Venice Classic Radio (VCR Auditorium) free stream.
    pub radio_venice_url: String,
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

    /// Local wake word trigger. Model files are supplied by the operator.
    pub assistant_wakeword_enabled: bool,
    /// Empty = derive from `data_dir/wakeword`.
    pub assistant_wakeword_dir: PathBuf,
    /// Model file inside the wake word directory.
    pub assistant_wakeword_model: String,
    /// Marusia recurrent state file.
    pub assistant_wakeword_state: String,
    /// Score needed for a wake word trigger.
    pub assistant_wakeword_threshold: f32,
    /// Positive chunks needed to trigger (1..12).
    pub assistant_wakeword_min_hits: u32,
    /// Raw PCM RMS energy gate; 0 disables the filter.
    pub assistant_wakeword_vad_rms: f32,
    /// Minimum gap between two wake word triggers.
    pub assistant_wakeword_cooldown_ms: u64,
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
            airplay_pa_tlength_ms: 180,
            airplay_pa_prebuf_ms: 90,
            airplay_pa_minreq_ms: 30,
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
            assistant_latitude: 0.0,
            assistant_longitude: 0.0,
            assistant_weather_url: "https://api.open-meteo.com/v1/forecast".into(),
            assistant_weather_geocode_url: "https://geocoding-api.open-meteo.com/v1/search".into(),
            assistant_weather_timeout_s: 10,
            assistant_weather_refresh_min: 15,
            assistant_weather_forecast_days: 16,
            radio_jazz_mix1_url:
                "https://streams.radiomast.io/f0ac4bf3-bbe5-4edb-b828-193e0fdc4f2f".into(),
            radio_jazz_mix2_url:
                "https://streams.radiomast.io/8a384ff3-6fd1-4e5d-b47d-0cbefeffe8d7".into(),
            radio_jazz_dreams_url:
                "https://streams.radiomast.io/023112c3-d0cc-4741-a54c-17db2098c54c".into(),
            radio_venice_url: "https://de2.streamingpulse.com/stream/vcr".into(),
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
            assistant_min_listen_ms: 1500,
            assistant_speech_timeout_ms: 6000,
            assistant_followup: true,
            assistant_followup_gap_ms: 200,
            assistant_wakeword_enabled: true,
            assistant_wakeword_dir: PathBuf::new(),
            assistant_wakeword_model: "kws.onnx".into(),
            assistant_wakeword_state: "kws_state.npz".into(),
            assistant_wakeword_threshold: 0.93,
            assistant_wakeword_min_hits: 1,
            assistant_wakeword_vad_rms: 800.0,
            assistant_wakeword_cooldown_ms: 2000,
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
        put!("gamma", u8::from(self.gamma_disabled));
        put!("led_dry", u8::from(self.led_dry));
        put!("led_sysfs", self.led_sysfs.display());
        put!("input_dir", self.input_dir.display());
        put!("tap_ms", self.tap_ms);
        put!("long_ms", self.long_ms);
        put!("double_ms", self.double_ms);
        put!("swipe_pct", self.swipe_pct);
        put!("swipe_min_px", self.swipe_min_px);
        put!("rot_min_deg", self.rot_min_deg);
        put!("rot_step_deg", self.rot_step_deg);
        put!("tap_noise_ms", self.tap_noise_ms);
        put!("mus_volume_default", self.mus_volume_default);
        put!("sys_volume_default", self.sys_volume_default);
        put!("volume_deg_per_percent", self.volume_deg_per_percent);
        put!("volume_update_ms", self.volume_update_ms);
        put!("volume_led_off_ms", self.volume_led_off_ms);
        put!("pairing_timeout", self.pairing_timeout_s);
        put!("bt_auto_power", u8::from(self.bt_auto_power));
        put!("asset_dir", self.asset_dir.display());
        put!("data_dir", self.data_dir.display());
        put!("a2dp_aac_max_bitrate_kbps", self.a2dp_aac_max_bitrate_kbps);
        put!("a2dp_pa_tlength_ms", self.a2dp_pa_tlength_ms);
        put!("a2dp_pa_prebuf_ms", self.a2dp_pa_prebuf_ms);
        put!("a2dp_pa_minreq_ms", self.a2dp_pa_minreq_ms);
        put!("airplay_enabled", u8::from(self.airplay_enabled));
        put!("airplay_name", &self.airplay_name);
        put!("airplay_port", self.airplay_port);
        put!("airplay_pa_tlength_ms", self.airplay_pa_tlength_ms);
        put!("airplay_pa_prebuf_ms", self.airplay_pa_prebuf_ms);
        put!("airplay_pa_minreq_ms", self.airplay_pa_minreq_ms);
        put!("lib_pulse_simple", &self.lib_pulse_simple);
        put!("lib_pulse", &self.lib_pulse);
        put!("assistant_enabled", u8::from(self.assistant_enabled));
        put!("assistant_env", self.assistant_env_path.display());
        put!(
            "assistant_prompt_file",
            self.assistant_prompt_file().display()
        );
        put!("assistant_stt_url", &self.assistant_stt_url);
        put!("assistant_stt_model", &self.assistant_stt_model);
        put!("assistant_stt_language", &self.assistant_stt_language);
        put!("assistant_llm_url", &self.assistant_llm_url);
        put!("assistant_llm_model", &self.assistant_llm_model);
        put!("assistant_tts_url", &self.assistant_tts_url);
        put!("assistant_tts_model", &self.assistant_tts_model);
        put!("assistant_latitude", self.assistant_latitude);
        put!("assistant_longitude", self.assistant_longitude);
        put!("assistant_weather_url", &self.assistant_weather_url);
        put!(
            "assistant_weather_geocode_url",
            &self.assistant_weather_geocode_url
        );
        put!(
            "assistant_weather_timeout_s",
            self.assistant_weather_timeout_s
        );
        put!(
            "assistant_weather_refresh_min",
            self.assistant_weather_refresh_min
        );
        put!(
            "assistant_weather_forecast_days",
            self.assistant_weather_forecast_days
        );
        put!("radio_jazz_mix1_url", &self.radio_jazz_mix1_url);
        put!("radio_jazz_mix2_url", &self.radio_jazz_mix2_url);
        put!("radio_jazz_dreams_url", &self.radio_jazz_dreams_url);
        put!("radio_venice_url", &self.radio_venice_url);
        put!("assistant_mic_source", &self.assistant_mic_source);
        put!("assistant_sink", &self.assistant_sink);
        put!("assistant_max_record_s", self.assistant_max_record_s);
        put!("assistant_stt_timeout_s", self.assistant_stt_timeout_s);
        put!("assistant_llm_timeout_s", self.assistant_llm_timeout_s);
        put!("assistant_tts_timeout_s", self.assistant_tts_timeout_s);
        put!("assistant_history_pairs", self.assistant_history_pairs);
        put!(
            "assistant_history_idle_min",
            self.assistant_history_idle_min
        );
        put!("assistant_vad_threshold", self.assistant_vad_threshold);
        put!("assistant_silence_ms", self.assistant_silence_ms);
        put!("assistant_min_listen_ms", self.assistant_min_listen_ms);
        put!(
            "assistant_speech_timeout_ms",
            self.assistant_speech_timeout_ms
        );
        put!("assistant_followup", self.assistant_followup);
        put!("assistant_followup_gap_ms", self.assistant_followup_gap_ms);
        put!(
            "assistant_wakeword_enabled",
            u8::from(self.assistant_wakeword_enabled)
        );
        put!(
            "assistant_wakeword_dir",
            self.assistant_wakeword_dir.display()
        );
        put!("assistant_wakeword_model", &self.assistant_wakeword_model);
        put!("assistant_wakeword_state", &self.assistant_wakeword_state);
        put!(
            "assistant_wakeword_threshold",
            self.assistant_wakeword_threshold
        );
        put!(
            "assistant_wakeword_min_hits",
            self.assistant_wakeword_min_hits
        );
        put!(
            "assistant_wakeword_vad_rms",
            self.assistant_wakeword_vad_rms
        );
        put!(
            "assistant_wakeword_cooldown_ms",
            self.assistant_wakeword_cooldown_ms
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
    fn parse_u8(key: &str, v: &str) -> Result<u8, String> {
        let n = parse_u64(key, v)?;
        u8::try_from(n).map_err(|_| format!("{key}: value out of u8 range"))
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
        "gamma" => cfg.gamma_disabled = parse_bool01(key, v)?,
        "led_dry" => cfg.led_dry = parse_bool01(key, v)?,
        "led_sysfs" => cfg.led_sysfs = PathBuf::from(v),
        "input_dir" => cfg.input_dir = PathBuf::from(v),
        "tap_ms" => cfg.tap_ms = parse_u64(key, v)?,
        "long_ms" => cfg.long_ms = parse_u64(key, v)?,
        "double_ms" => cfg.double_ms = parse_u64(key, v)?,
        "swipe_pct" => cfg.swipe_pct = parse_f64(key, v)?,
        "swipe_min_px" => cfg.swipe_min_px = parse_f64(key, v)?,
        "rot_min_deg" => cfg.rot_min_deg = parse_f64(key, v)?,
        "rot_step_deg" => cfg.rot_step_deg = parse_f64(key, v)?,
        "tap_noise_ms" => cfg.tap_noise_ms = parse_u64(key, v)?,
        "mus_volume_default" => cfg.mus_volume_default = parse_u32(key, v)?,
        "sys_volume_default" => cfg.sys_volume_default = parse_u32(key, v)?,
        "volume_deg_per_percent" => cfg.volume_deg_per_percent = parse_f64(key, v)?,
        "volume_update_ms" => cfg.volume_update_ms = parse_u64(key, v)?,
        "volume_led_off_ms" => cfg.volume_led_off_ms = parse_u64(key, v)?,
        "pairing_timeout" => cfg.pairing_timeout_s = parse_u64(key, v)?,
        "bt_auto_power" => cfg.bt_auto_power = parse_bool01(key, v)?,
        "asset_dir" => cfg.asset_dir = PathBuf::from(v),
        "data_dir" => cfg.data_dir = PathBuf::from(v),
        "a2dp_aac_max_bitrate_kbps" => cfg.a2dp_aac_max_bitrate_kbps = parse_u32(key, v)?,
        "a2dp_pa_tlength_ms" => cfg.a2dp_pa_tlength_ms = parse_u32(key, v)?,
        "a2dp_pa_prebuf_ms" => cfg.a2dp_pa_prebuf_ms = parse_u32(key, v)?,
        "a2dp_pa_minreq_ms" => cfg.a2dp_pa_minreq_ms = parse_u32(key, v)?,
        "airplay_enabled" => cfg.airplay_enabled = parse_bool01(key, v)?,
        "airplay_name" => cfg.airplay_name = v.to_string(),
        "airplay_port" => cfg.airplay_port = parse_u16(key, v)?,
        "airplay_pa_tlength_ms" => cfg.airplay_pa_tlength_ms = parse_u32(key, v)?,
        "airplay_pa_prebuf_ms" => cfg.airplay_pa_prebuf_ms = parse_u32(key, v)?,
        "airplay_pa_minreq_ms" => cfg.airplay_pa_minreq_ms = parse_u32(key, v)?,
        "lib_pulse_simple" => cfg.lib_pulse_simple = v.to_string(),
        "lib_pulse" => cfg.lib_pulse = v.to_string(),
        "assistant_enabled" => cfg.assistant_enabled = parse_bool01(key, v)?,
        "assistant_env" => cfg.assistant_env_path = PathBuf::from(v),
        "assistant_prompt_file" => cfg.assistant_prompt_file = PathBuf::from(v),
        "assistant_stt_url" => cfg.assistant_stt_url = v.to_string(),
        "assistant_stt_model" => cfg.assistant_stt_model = v.to_string(),
        "assistant_stt_language" => cfg.assistant_stt_language = v.to_string(),
        "assistant_llm_url" => cfg.assistant_llm_url = v.to_string(),
        "assistant_llm_model" => cfg.assistant_llm_model = v.to_string(),
        "assistant_tts_url" => cfg.assistant_tts_url = v.to_string(),
        "assistant_tts_model" => cfg.assistant_tts_model = v.to_string(),
        "assistant_latitude" => cfg.assistant_latitude = parse_f64(key, v)?,
        "assistant_longitude" => cfg.assistant_longitude = parse_f64(key, v)?,
        "assistant_weather_url" => cfg.assistant_weather_url = v.to_string(),
        "assistant_weather_geocode_url" => cfg.assistant_weather_geocode_url = v.to_string(),
        "assistant_weather_timeout_s" => cfg.assistant_weather_timeout_s = parse_u64(key, v)?,
        "assistant_weather_refresh_min" => cfg.assistant_weather_refresh_min = parse_u64(key, v)?,
        "assistant_weather_forecast_days" => {
            cfg.assistant_weather_forecast_days = parse_u8(key, v)?
        }
        "radio_jazz_mix1_url" => cfg.radio_jazz_mix1_url = v.to_string(),
        "radio_jazz_mix2_url" => cfg.radio_jazz_mix2_url = v.to_string(),
        "radio_jazz_dreams_url" => cfg.radio_jazz_dreams_url = v.to_string(),
        "radio_venice_url" => cfg.radio_venice_url = v.to_string(),
        "assistant_mic_source" => cfg.assistant_mic_source = v.to_string(),
        "assistant_sink" => cfg.assistant_sink = v.to_string(),
        "assistant_max_record_s" => cfg.assistant_max_record_s = parse_u64(key, v)?,
        "assistant_stt_timeout_s" => cfg.assistant_stt_timeout_s = parse_u64(key, v)?,
        "assistant_llm_timeout_s" => cfg.assistant_llm_timeout_s = parse_u64(key, v)?,
        "assistant_tts_timeout_s" => cfg.assistant_tts_timeout_s = parse_u64(key, v)?,
        "assistant_history_pairs" => cfg.assistant_history_pairs = parse_usize(key, v)?,
        "assistant_history_idle_min" => cfg.assistant_history_idle_min = parse_u64(key, v)?,
        "assistant_vad_threshold" => cfg.assistant_vad_threshold = parse_f64(key, v)?,
        "assistant_silence_ms" => cfg.assistant_silence_ms = parse_u64(key, v)?,
        "assistant_min_listen_ms" => cfg.assistant_min_listen_ms = parse_u64(key, v)?,
        "assistant_speech_timeout_ms" => cfg.assistant_speech_timeout_ms = parse_u64(key, v)?,
        "assistant_followup" => cfg.assistant_followup = parse_bool01(key, v)?,
        "assistant_followup_gap_ms" => cfg.assistant_followup_gap_ms = parse_u64(key, v)?,
        "assistant_wakeword_enabled" => cfg.assistant_wakeword_enabled = parse_bool01(key, v)?,
        "assistant_wakeword_dir" => cfg.assistant_wakeword_dir = PathBuf::from(v),
        "assistant_wakeword_model" => cfg.assistant_wakeword_model = v.to_string(),
        "assistant_wakeword_state" => cfg.assistant_wakeword_state = v.to_string(),
        "assistant_wakeword_threshold" => {
            cfg.assistant_wakeword_threshold = parse_f64(key, v)? as f32
        }
        "assistant_wakeword_min_hits" => cfg.assistant_wakeword_min_hits = parse_u32(key, v)?,
        "assistant_wakeword_vad_rms" => cfg.assistant_wakeword_vad_rms = parse_f64(key, v)? as f32,
        "assistant_wakeword_cooldown_ms" => cfg.assistant_wakeword_cooldown_ms = parse_u64(key, v)?,
        _ => {
            return Err(format!("unknown key '{key}' from {source}"));
        }
    }
    Ok(())
}

/// Empty override falls back to `fallback`; otherwise use the override.
fn resolve_path(override_: &Path, fallback: PathBuf) -> PathBuf {
    if override_.as_os_str().is_empty() {
        fallback
    } else {
        override_.to_path_buf()
    }
}

impl Config {
    /// Load config: defaults -> config file -> whitelisted environment.
    /// Invalid values are logged and ignored (safe defaults stay).
    ///
    /// Env overrides are intentionally limited to service/debug switches:
    /// `CAPSULA_CONFIG_FILE`, `CAPSULA_LOG`, `CAPSULA_GAMMA`,
    /// `CAPSULA_BT_AUTO_POWER`, `CAPSULA_LED_DRY`. Everything else is
    /// config-file only (lowercase keys, e.g. `tap_ms`, `led_dry`).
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
            let config_key = key
                .strip_prefix("CAPSULA_")
                .unwrap_or(key)
                .to_ascii_lowercase();
            if let Err(e) = apply_key(&mut cfg, &config_key, &v, "env") {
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
                "tap_ms/long_ms/double_ms must be > 0".into(),
            ));
        }
        if self.long_ms < self.tap_ms {
            return Err(CapError::Config("long_ms must be >= tap_ms".into()));
        }
        if self.a2dp_aac_max_bitrate_kbps > AAC_MAX_BITRATE_KBPS {
            return Err(CapError::Config(format!(
                "a2dp_aac_max_bitrate_kbps out of 0..{AAC_MAX_BITRATE_KBPS}"
            )));
        }
        if self.a2dp_pa_tlength_ms == 0
            || self.a2dp_pa_prebuf_ms == 0
            || self.a2dp_pa_minreq_ms == 0
        {
            return Err(CapError::Config(
                "a2dp_pa_tlength_ms/prebuf_ms/minreq_ms must be > 0".into(),
            ));
        }
        if self.airplay_name.trim().is_empty() {
            return Err(CapError::Config("airplay_name must not be empty".into()));
        }
        if self.airplay_port == 0 {
            return Err(CapError::Config("airplay_port out of 1..65535".into()));
        }
        if self.airplay_pa_tlength_ms == 0
            || self.airplay_pa_prebuf_ms == 0
            || self.airplay_pa_minreq_ms == 0
        {
            return Err(CapError::Config(
                "airplay_pa_tlength_ms/prebuf_ms/minreq_ms must be > 0".into(),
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
        if self.assistant_weather_url.trim().is_empty()
            || self.assistant_weather_geocode_url.trim().is_empty()
        {
            return Err(CapError::Config(
                "assistant_weather_url / geocode_url must not be empty".into(),
            ));
        }
        for (name, url) in [
            ("radio_jazz_mix1_url", &self.radio_jazz_mix1_url),
            ("radio_jazz_mix2_url", &self.radio_jazz_mix2_url),
            ("radio_jazz_dreams_url", &self.radio_jazz_dreams_url),
            ("radio_venice_url", &self.radio_venice_url),
        ] {
            if !(url.starts_with("https://") || url.starts_with("http://")) {
                return Err(CapError::Config(format!("{name} must be an http(s) URL")));
            }
        }
        if !(-90.0..=90.0).contains(&self.assistant_latitude) {
            return Err(CapError::Config("assistant_latitude out of -90..90".into()));
        }
        if !(-180.0..=180.0).contains(&self.assistant_longitude) {
            return Err(CapError::Config(
                "assistant_longitude out of -180..180".into(),
            ));
        }
        if self.assistant_weather_forecast_days > 16 {
            return Err(CapError::Config(
                "assistant_weather_forecast_days out of 0..16".into(),
            ));
        }
        if self.assistant_weather_refresh_min > 1440 {
            return Err(CapError::Config(
                "assistant_weather_refresh_min out of 0..1440".into(),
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
        if !(200..=10_000).contains(&self.assistant_silence_ms) {
            return Err(CapError::Config(
                "ASSISTANT_SILENCE_MS out of 200..10000".into(),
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
        if !(0.05..=0.95).contains(&self.assistant_wakeword_threshold) {
            return Err(CapError::Config(
                "assistant_wakeword_threshold out of 0.05..0.95".into(),
            ));
        }
        if !(1..=12).contains(&self.assistant_wakeword_min_hits) {
            return Err(CapError::Config(
                "assistant_wakeword_min_hits out of 1..12".into(),
            ));
        }
        if !(0.0..=20_000.0).contains(&self.assistant_wakeword_vad_rms) {
            return Err(CapError::Config(
                "assistant_wakeword_vad_rms out of 0..20000".into(),
            ));
        }
        if self.assistant_wakeword_cooldown_ms > 60_000 {
            return Err(CapError::Config(
                "assistant_wakeword_cooldown_ms out of 0..60000".into(),
            ));
        }
        if self.assistant_wakeword_enabled && self.assistant_wakeword_model.trim().is_empty() {
            return Err(CapError::Config(
                "assistant_wakeword_model must not be empty when wake word is enabled".into(),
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

    /// Persisted local music volume. BT/AVRCP and AirPlay source volume are
    /// owned by the source and are not written here.
    pub fn mus_volume_file(&self) -> PathBuf {
        self.data_dir.join("config").join("mus_volume")
    }

    /// Secret file for the assistant. Never commit it; the daemon only reads.
    pub fn assistant_env_file(&self) -> PathBuf {
        resolve_path(
            &self.assistant_env_path,
            self.data_dir.join("config").join("assistant.env"),
        )
    }

    /// Editable, non-secret system prompt. Overridable by
    /// `CAPSULA_ASSISTANT_PROMPT_FILE`; an empty value follows `data_dir`.
    pub fn assistant_prompt_file(&self) -> PathBuf {
        resolve_path(
            &self.assistant_prompt_file,
            self.data_dir.join("config").join("assistant_prompt.txt"),
        )
    }

    /// Directory with the three ONNX files used by the wake word detector.
    /// Empty config value follows `data_dir`. Models are supplied by the
    /// operator and are never stored in the repository.
    pub fn assistant_wakeword_dir(&self) -> PathBuf {
        resolve_path(&self.assistant_wakeword_dir, self.data_dir.join("wakeword"))
    }
}

/// Load the system-sounds volume. UI sounds use a separate file and are not
/// touched by `mus_volume`, BT/AVRCP or AirPlay.
pub fn load_sys_volume(cfg: &Config) -> u32 {
    let path = cfg.sys_volume_file();
    match std::fs::read_to_string(&path) {
        Ok(text) => match text.trim().parse::<i64>() {
            Ok(n) if (0..=100).contains(&n) => n as u32,
            Ok(n) => {
                tracing::warn!(value = n, file = %path.display(),
                    "sys_volume out of range; using default");
                cfg.sys_volume_default
            }
            Err(_) => {
                tracing::warn!(file = %path.display(),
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

/// Load persisted local `mus_volume`. BT/AVRCP and AirPlay source volume are
/// not read from or written to this file. `mus_volume_default` is fallback.
pub fn load_mus_volume(cfg: &Config) -> u32 {
    let path = cfg.mus_volume_file();
    match std::fs::read_to_string(&path) {
        Ok(text) => match text.trim().parse::<i64>() {
            Ok(n) if (0..=100).contains(&n) => n as u32,
            Ok(n) => {
                tracing::warn!(value = n, file = %path.display(),
                    "mus_volume out of range; using default");
                cfg.mus_volume_default
            }
            Err(_) => {
                tracing::warn!(file = %path.display(),
                    "mus_volume file corrupted; using default");
                cfg.mus_volume_default
            }
        },
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => cfg.mus_volume_default,
        Err(e) => {
            tracing::warn!(error = %e, "mus_volume file unreadable; using default");
            cfg.mus_volume_default
        }
    }
}

/// Persist local `mus_volume`. Not called for BT/AVRCP, AirPlay or cast/source
/// volume. Callers keep in-memory `mus_volume` regardless; persistence is
/// best-effort and never fatal.
pub fn save_mus_volume(cfg: &Config, pct: u32) -> CapResult<()> {
    let pct = pct.clamp(0, 100);
    let path = cfg.mus_volume_file();
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(CapError::other)?;
    }
    std::fs::write(&path, format!("{pct}\n")).map_err(CapError::other)?;
    Ok(())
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
        assert_eq!(cfg.assistant_latitude, 0.0);
        assert_eq!(cfg.assistant_longitude, 0.0);
        assert_eq!(cfg.assistant_weather_timeout_s, 10);
        assert_eq!(cfg.assistant_weather_refresh_min, 15);
        assert_eq!(cfg.assistant_weather_forecast_days, 16);
        assert_eq!(
            cfg.assistant_weather_url,
            "https://api.open-meteo.com/v1/forecast"
        );
        assert_eq!(
            cfg.assistant_weather_geocode_url,
            "https://geocoding-api.open-meteo.com/v1/search"
        );
        assert!(
            cfg.radio_jazz_mix1_url
                .starts_with("https://streams.radiomast.io/")
        );
        assert!(
            cfg.radio_jazz_mix2_url
                .starts_with("https://streams.radiomast.io/")
        );
        assert!(
            cfg.radio_jazz_dreams_url
                .starts_with("https://streams.radiomast.io/")
        );
        assert_eq!(
            cfg.radio_venice_url,
            "https://de2.streamingpulse.com/stream/vcr"
        );
        assert_eq!(cfg.assistant_silence_ms, 2500);
        assert_eq!(cfg.assistant_min_listen_ms, 1500);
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
        assert!(cfg.assistant_wakeword_enabled);
        assert_eq!(cfg.assistant_wakeword_model, "kws.onnx");
        assert_eq!(cfg.assistant_wakeword_state, "kws_state.npz");
        assert_eq!(cfg.assistant_wakeword_threshold, 0.93);
        assert_eq!(cfg.assistant_wakeword_min_hits, 1);
        assert_eq!(cfg.assistant_wakeword_vad_rms, 800.0);
        assert_eq!(cfg.assistant_wakeword_cooldown_ms, 2000);
        assert_eq!(
            cfg.assistant_wakeword_dir(),
            PathBuf::from("/data/capsula/wakeword")
        );
    }

    #[test]
    fn wakeword_keys_are_parsed_and_bounded() {
        let mut cfg = Config::default();
        apply_key(&mut cfg, "assistant_wakeword_enabled", "1", "test").unwrap();
        apply_key(
            &mut cfg,
            "assistant_wakeword_dir",
            "/models/wakeword",
            "test",
        )
        .unwrap();
        apply_key(
            &mut cfg,
            "assistant_wakeword_model",
            "my_classifier.onnx",
            "test",
        )
        .unwrap();
        apply_key(
            &mut cfg,
            "assistant_wakeword_state",
            "kws_state.npz",
            "test",
        )
        .unwrap();
        apply_key(&mut cfg, "assistant_wakeword_threshold", "0.93", "test").unwrap();
        apply_key(&mut cfg, "assistant_wakeword_min_hits", "4", "test").unwrap();
        apply_key(&mut cfg, "assistant_wakeword_vad_rms", "700", "test").unwrap();
        apply_key(&mut cfg, "assistant_wakeword_cooldown_ms", "1500", "test").unwrap();
        cfg.validate().unwrap();
        assert!(cfg.assistant_wakeword_enabled);
        assert_eq!(
            cfg.assistant_wakeword_dir(),
            PathBuf::from("/models/wakeword")
        );
        assert_eq!(cfg.assistant_wakeword_model, "my_classifier.onnx");
        assert_eq!(cfg.assistant_wakeword_state, "kws_state.npz");
        assert_eq!(cfg.assistant_wakeword_threshold, 0.93);
        assert_eq!(cfg.assistant_wakeword_min_hits, 4);
        assert_eq!(cfg.assistant_wakeword_vad_rms, 700.0);
        assert_eq!(cfg.assistant_wakeword_cooldown_ms, 1500);

        apply_key(&mut cfg, "assistant_wakeword_threshold", "1.5", "test").unwrap();
        assert!(cfg.validate().is_err());
        apply_key(&mut cfg, "assistant_wakeword_threshold", "0.5", "test").unwrap();
        apply_key(&mut cfg, "assistant_wakeword_min_hits", "4", "test").unwrap();
        apply_key(&mut cfg, "assistant_wakeword_vad_rms", "20001", "test").unwrap();
        assert!(cfg.validate().is_err());
        apply_key(&mut cfg, "assistant_wakeword_vad_rms", "700", "test").unwrap();
        cfg.validate().unwrap();
    }

    #[test]
    fn weather_keys_are_parsed_and_bounded() {
        let mut cfg = Config::default();
        apply_key(&mut cfg, "assistant_latitude", "50.45", "test").unwrap();
        apply_key(&mut cfg, "assistant_longitude", "30.52", "test").unwrap();
        apply_key(&mut cfg, "assistant_weather_timeout_s", "20", "test").unwrap();
        apply_key(&mut cfg, "assistant_weather_refresh_min", "30", "test").unwrap();
        apply_key(&mut cfg, "assistant_weather_forecast_days", "7", "test").unwrap();
        cfg.validate().unwrap();
        assert_eq!(cfg.assistant_latitude, 50.45);
        assert_eq!(cfg.assistant_longitude, 30.52);
        assert_eq!(cfg.assistant_weather_timeout_s, 20);
        assert_eq!(cfg.assistant_weather_refresh_min, 30);
        assert_eq!(cfg.assistant_weather_forecast_days, 7);

        apply_key(&mut cfg, "assistant_weather_forecast_days", "17", "test").unwrap();
        assert!(cfg.validate().is_err());
        apply_key(&mut cfg, "assistant_weather_forecast_days", "7", "test").unwrap();
        apply_key(&mut cfg, "assistant_latitude", "91", "test").unwrap();
        assert!(cfg.validate().is_err());
        apply_key(&mut cfg, "assistant_latitude", "50.45", "test").unwrap();
        apply_key(&mut cfg, "assistant_weather_refresh_min", "1441", "test").unwrap();
        assert!(cfg.validate().is_err());
    }

    #[test]
    fn radio_keys_are_parsed_and_validated() {
        let mut cfg = Config::default();
        apply_key(
            &mut cfg,
            "radio_jazz_mix1_url",
            "https://example.test/mix1",
            "test",
        )
        .unwrap();
        apply_key(
            &mut cfg,
            "radio_jazz_dreams_url",
            "https://example.test/dreams",
            "test",
        )
        .unwrap();
        apply_key(
            &mut cfg,
            "radio_venice_url",
            "https://example.test/venice",
            "test",
        )
        .unwrap();
        cfg.validate().unwrap();
        assert_eq!(cfg.radio_jazz_mix1_url, "https://example.test/mix1");
        assert_eq!(cfg.radio_jazz_dreams_url, "https://example.test/dreams");
        assert_eq!(cfg.radio_venice_url, "https://example.test/venice");

        apply_key(&mut cfg, "radio_jazz_mix2_url", "not-a-url", "test").unwrap();
        assert!(cfg.validate().is_err());
    }

    #[test]
    fn file_overrides_defaults_but_env_whitelist_is_small() {
        let dir = std::env::temp_dir().join(format!("capsula-cfg-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let f = dir.join("capsulad.conf");
        std::fs::write(&f, "tap_ms=250\ngamma=0\n").unwrap();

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
        for key in ["i2c_device", "i2c_address"] {
            assert!(apply_key(&mut cfg, key, "0x5a", "test").is_err(), "{key}");
        }
    }

    #[test]
    fn assistant_prompt_file_can_be_overridden_or_derived() {
        let mut cfg = Config::default();
        apply_key(
            &mut cfg,
            "assistant_prompt_file",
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
            "a2dp",
            "lib_sbc",
            "sbc_max_bitpool",
            "lib_dbus",
            "map",
            "rot_flip",
            "pulse_backend",
            "volume_default",
        ] {
            assert!(apply_key(&mut cfg, key, "1", "test").is_err(), "{key}");
        }
    }

    #[test]
    fn invalid_values_rejected() {
        let mut cfg = Config::default();
        assert!(apply_key(&mut cfg, "sys_volume_default", "150", "test").is_ok());
        assert!(cfg.validate().is_err());

        let mut cfg = Config::default();
        assert!(apply_key(&mut cfg, "assistant_silence_ms", "100", "test").is_ok());
        assert!(cfg.validate().is_err());
    }

    #[test]
    fn aac_max_bitrate_is_parsed_and_bounded() {
        let mut cfg = Config::default();
        apply_key(&mut cfg, "a2dp_aac_max_bitrate_kbps", "320", "test").unwrap();
        assert_eq!(cfg.a2dp_aac_max_bitrate_kbps, 320);
        cfg.validate().unwrap();

        apply_key(&mut cfg, "a2dp_aac_max_bitrate_kbps", "0", "test").unwrap();
        assert_eq!(cfg.a2dp_aac_max_bitrate_kbps, 0);
        cfg.validate().unwrap();

        apply_key(
            &mut cfg,
            "a2dp_aac_max_bitrate_kbps",
            &format!("{}", AAC_MAX_BITRATE_KBPS + 1),
            "test",
        )
        .unwrap();
        assert!(cfg.validate().is_err());
    }

    #[test]
    fn mus_volume_file_is_read_and_clamped() {
        let mut cfg = Config::default();
        let dir = std::env::temp_dir().join(format!("capsula-mus-volume-{}", std::process::id()));
        cfg.data_dir = dir.clone();
        cfg.mus_volume_default = 40;
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(load_mus_volume(&cfg), 40, "missing file -> default");
        save_mus_volume(&cfg, 65).unwrap();
        assert_eq!(load_mus_volume(&cfg), 65);
        std::fs::write(cfg.mus_volume_file(), "140\n").unwrap();
        assert_eq!(load_mus_volume(&cfg), 40, "out of range -> default");
        save_mus_volume(&cfg, 140).unwrap();
        assert_eq!(load_mus_volume(&cfg), 100, "save clamps");
        let _ = std::fs::remove_dir_all(&dir);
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
