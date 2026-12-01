//! `capsula` - Rust replacement for the local control plane of Capsula Large.
//!
//! One library crate powering the multicall `capsulad` binary: daemon mode by
//! default, plus `ledctl`, `animctl`, `touchctl`, `capplay`, and `capbt`
//! subcommands (spec section 7).
//!
//! # API stability
//!
//! [`run`] is the supported entry point for the multicall binary. The monolith
//! stays single-process with no custom IPC; internally, the stable in-crate
//! stack contracts are `led`/`anim`, `touch`, `bluetooth`, `audio`, `player`,
//! and `config`. Stacks expose cloneable handles, commands/events and state
//! snapshots; policy, assistant, pairing and extended functionality are
//! consumers built on top (`VolumeApi` already covers `master` sink volume;
//! `MusicHandle` is a cloneable music command/status handle). Public enums used
//! across this boundary are `#[non_exhaustive]`. Some implementation details
//! remain `pub(crate)`. External semver is not the v1.1.0 contract.
//!
//! Subsystem boundaries (spec 5.2):
//! - [`config`]  - config file loading, small env whitelist, validation, defaults
//! - [`error`]   - typed errors
//! - `logging`   - tracing initialization
//! - `fsutil`    - atomic file helpers
//! - [`led`]     - sysfs LED channels, logical RGB map, gamma, ambient light
//! - [`anim`]    - stock JSON animation parser, timeline, playback
//! - [`touch`]   - evdev discovery, gestures, mic switch
//! - `assistant` - long_press voice assistant (Deepgram STT/TTS, DeepSeek)
//! - [`audio`]   - Symphonia decoding, A2DP AAC data plane, PulseAudio output
//! - `player`    - SoundsLane / MusicLane workers
//! - [`bluetooth`] - BlueZ D-Bus client, agent, AVRCP, A2DP AAC endpoint
//! - `daemon`    - event bus, behavior table, LED ownership, volume

mod app;
mod http;
mod tools;

pub mod assistant;
pub mod cli;
pub mod daemon;
pub mod fsutil;
pub mod logging;
pub mod player;

pub use app::run;

pub mod anim;
pub mod audio;
pub mod bluetooth;
pub mod config;
pub mod error;
pub mod led;
pub mod touch;
