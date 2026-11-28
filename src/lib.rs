//! `capsula` — Rust replacement for the local control plane of Capsula Large.
//!
//! One library crate powering the multicall `capsulad` binary: daemon mode by
//! default, plus `ledctl`, `animctl`, `touchctl`, `capplay`, and `capbt`
//! subcommands (spec section 7).
//!
//! Subsystem boundaries (spec 5.2):
//! - [`config`]  — config file loading, small env whitelist, validation, defaults
//! - [`error`]   — typed errors
//! - [`logging`] — tracing initialization
//! - [`fsutil`]  — atomic file helpers
//! - [`led`]     — sysfs LED channels, logical RGB map, gamma, ambient light
//! - [`anim`]    — stock JSON animation parser, timeline, playback
//! - [`touch`]   — evdev discovery, gestures, mic switch
//! - [`assistant`] — long_press voice assistant (Deepgram STT/TTS, DeepSeek)
//! - [`audio`]   — Symphonia decoding, A2DP AAC data plane, PulseAudio output
//! - [`player`]  — SoundsLane / MusicLane workers
//! - [`bluetooth`] — BlueZ D-Bus client, agent, AVRCP, A2DP AAC endpoint
//! - [`daemon`]  — event bus, behavior table, LED ownership, volume

pub mod anim;
pub mod assistant;
pub mod audio;
pub mod bluetooth;
pub mod cli;
pub mod config;
pub mod daemon;
pub mod error;
pub mod fsutil;
pub mod led;
pub mod logging;
pub mod player;
pub mod touch;
