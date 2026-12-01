//! Orchestrator (spec 16): wires touch, Bluetooth, players, LED manager and
//! the volume state machine into one daemon. Runs on a Tokio current-thread
//! runtime (spec 5.3); blocking work lives in dedicated worker threads.

use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use tokio::sync::{mpsc, oneshot};

use crate::anim::timeline;
use crate::assistant::intents::AssistantAction;
use crate::assistant::{self, AssistantContext, AssistantKeys, History};
use crate::audio::airplay::{self, AirplayEvent, AirplayService};
use crate::bluetooth::avrcp::AvrcpCommand;
use crate::bluetooth::{BluezService, BtCommand, BtEvent};
use crate::config::Config;
use crate::daemon::actions::{
    Assets, SND_BT_CONNECTED, SND_BT_DISCONNECTED, SND_BT_WAITING, SND_LISTENING_START,
    SND_VOLUME_TOUCH,
};
use crate::daemon::event::DaemonEvent;
use crate::daemon::led_manager::{LedManager, LedNotify, LedOwner};
use crate::error::{CapError, CapResult};
use crate::player::commands::MusicCommand;
use crate::player::{MusicLaneHandle, RadioCommand, RadioHandle, SoundsLaneHandle};
use crate::touch::Gesture;
use crate::touch::device::{TouchStreamEvent, spawn_mic_reader, spawn_touch_reader};
use crate::touch::discovery::discover;
use crate::touch::gestures::RotatePhase;
use crate::touch::mic::MicState;

/// State machine for the rotate→music-volume gesture. `current` lives only in
/// memory: the BT source is authoritative for AVRCP volume while connected and
/// remembers it across reconnects. While BT is connected the gesture writes
/// that source volume through AVRCP and only mirrors it in the LED/sound
/// feedback — it never stores a local speaker gain. `sys_volume` is a separate
/// file-backed UI-sound gain applied inside the sounds lane (never touched
/// here).
struct VolumeState {
    current: u32,
    /// Volume captured at rotate start.
    at_start: Option<u32>,
    cumulative_deg: f64,
    /// Throttle for the actual volume apply (PulseAudio or AVRCP).
    last_apply: Instant,
    /// Last 10% step already announced with `13_volume_touch`. A sound is
    /// played only when the target crosses a 10% boundary (0, 10, 20, ...).
    last_sound_step: Option<u32>,
    /// Level restored by `unmute`; remembered when `mute` sets volume to zero.
    last_nonzero: Option<u32>,
    pactl_available: bool,
    /// Last pct successfully applied to PulseAudio; reset when the route changes.
    last_pulse_applied: Option<u32>,
}

impl VolumeState {
    fn new(cfg: &Config) -> VolumeState {
        VolumeState {
            current: cfg.mus_volume_default,
            at_start: None,
            cumulative_deg: 0.0,
            last_apply: Instant::now() - Duration::from_secs(3600),
            last_sound_step: None,
            last_nonzero: None,
            pactl_available: true,
            last_pulse_applied: None,
        }
    }

    /// Target volume for the accumulated gesture degrees.
    fn target(&self, cfg: &Config) -> u32 {
        let Some(start) = self.at_start else {
            return self.current;
        };
        let delta = (self.cumulative_deg / cfg.volume_deg_per_percent).round() as i64;
        (start as i64 + delta).clamp(0, 100) as u32
    }

    /// Remember the current 10% bucket as already announced. Called at rotate
    /// start so the first frame does not click when the level is, say, 43%.
    fn mark_sound_step(&mut self, pct: u32) {
        self.last_sound_step = Some(pct / 10);
    }

    /// True when `target` crossed into a different 10% bucket. A rotated frame
    /// can skip several percent, so compare buckets instead of requiring an
    /// exact 10/20/... landing. One crossing = one sound request; overlapping
    /// is still prevented by SoundsLane's coalescing (280 ms).
    fn crossed_sound_step(&mut self, target: u32) -> bool {
        let step = target / 10;
        let crossed = self.last_sound_step.is_some_and(|prev| prev != step);
        self.last_sound_step = Some(step);
        crossed
    }
}

/// Send the explicit pairing close, at most once per window. Kept outside the
/// orchestrator so the policy can be tested without building every subsystem.
/// `DeviceConnected` must never reach this helper: the BT service owns the
/// 10 s Just Works grace and closes the window on its own timer or A2DP setup.
fn send_pairing_off(active: &mut bool, bt_cmds: Option<&mpsc::Sender<BtCommand>>) {
    if !*active {
        return;
    }
    *active = false;
    let Some(bt) = bt_cmds else {
        return;
    };
    if let Err(e) = bt.try_send(BtCommand::PairingOff) {
        tracing::warn!(error = %e, "pairing close command rejected");
    }
}

/// Visual cleanup only: no pairing policy command may be sent from here.
fn clear_pairing_visuals(pairing_wait_pending: &mut bool, led_manager: &LedManager) {
    *pairing_wait_pending = false;
    led_manager.clear_owner(LedOwner::PairingIntro);
    led_manager.clear_owner(LedOwner::PairingWaiting);
}

pub struct Orchestrator {
    cfg: Arc<Config>,
    led_notify_rx: Option<std::sync::mpsc::Receiver<LedNotify>>,
    assets: Assets,
    leds: Arc<crate::led::Leds>,
    led_manager: Arc<LedManager>,
    sounds: Option<SoundsLaneHandle>,
    music: Option<MusicLaneHandle>,
    /// Internet radio worker. Idle until the assistant selects a channel.
    radio: Option<RadioHandle>,
    volume: VolumeState,
    /// While true, rotate drives the source volume through AVRCP instead of
    /// the local PulseAudio sink.
    bt_connected: bool,
    /// `BT_waiting` must start only after `BT_intro` finished; the LED manager
    /// reports that through `LedNotify::Finished`.
    pairing_wait_pending: bool,
    pairing_window_active: bool,
    events_tx: mpsc::Sender<DaemonEvent>,
    events_rx: mpsc::Receiver<DaemonEvent>,
    /// Owns the shutdown flag for the current touch/mic reader generation.
    /// Replaced on every rescan so a partial input loss cannot leave duplicate
    /// readers alive.
    touch: Option<TouchSupervisor>,
    /// Shared with every touch bridge; events from a superseded generation
    /// are dropped before they reach the daemon bus.
    active_touch_generation: Arc<AtomicU64>,
    bt_cmds: Option<mpsc::Sender<BtCommand>>,

    // AirPlay 1 (RAOP) receiver.
    airplay: Option<AirplayService>,

    // Voice assistant (long_press). Keys live only in assistant.env.
    assistant_keys: Option<Arc<AssistantKeys>>,
    assistant_ctx: Option<AssistantContext>,
    assistant_history: Arc<Mutex<History>>,
    assistant_restore_play: Arc<Mutex<Option<bool>>>,
    /// Baseline for the local music queue across superseded assistant turns.
    local_restore_play: Arc<Mutex<Option<bool>>>,
    /// Explicit play/pause/track command from voice must win over cleanup.
    assistant_playback_override: Arc<AtomicBool>,
    /// Home weather forecast used as assistant prompt context.
    assistant_weather: assistant::weather::WeatherCache,
    assistant_duck: Arc<AtomicBool>,
    assistant_level: Arc<AtomicU32>,
    assistant_cancel: Option<Arc<AtomicBool>>,
    assistant_task: Option<tokio::task::AbortHandle>,
    /// Silent recorder that keeps the `speex` source warm after boot.
    assistant_mic_keeper_stop: Arc<AtomicBool>,
    assistant_mic_keeper: Option<std::thread::JoinHandle<()>>,
    /// False while an assistant turn owns the mic; the wake word watcher drops
    /// audio during a turn so TTS cannot trigger another one.
    wakeword_active: Arc<AtomicBool>,
}

impl Orchestrator {
    /// Build all subsystems. Every subsystem failure degrades instead of
    /// aborting the daemon (spec 1.1.9 / 2.3).
    pub async fn new(cfg: Config) -> CapResult<Orchestrator> {
        let mut volume_state = VolumeState::new(&cfg);
        let cfg = Arc::new(cfg);

        // Data dirs (spec 8.1).
        std::fs::create_dir_all(cfg.data_dir.join("music"))?;
        std::fs::create_dir_all(cfg.data_dir.join("config"))?;
        std::fs::create_dir_all(cfg.data_dir.join("state"))?;

        // LED: Ready/Unavailable/Degraded per runtime discovery.
        let leds = match crate::led::Leds::from_config(&cfg) {
            Ok(l) => {
                tracing::info!("led: Ready ({})", l.describe());
                Some(Arc::new(l))
            }
            Err(e) => {
                tracing::warn!("led: Unavailable ({e})");
                None
            }
        };
        let leds = leds.unwrap_or_else(|| {
            // Fall back to a dry-run sink so the daemon still runs.
            Arc::new(
                crate::led::Leds::from_config(&Config {
                    led_dry: true,
                    ..(*cfg).clone()
                })
                .expect("dry-run leds"),
            )
        });

        let (notify_tx, notify_rx) = std::sync::mpsc::channel::<LedNotify>();
        let led_manager = LedManager::new(leds.clone(), notify_tx);
        // LED watcher thread: deferred volume frames.
        {
            let m = led_manager.clone();
            let shutdown = Arc::new(AtomicBool::new(false));
            let volume_led_off_ms = cfg.volume_led_off_ms;
            std::thread::Builder::new()
                .name("led-watcher".into())
                .spawn(move || m.watch_deferred(shutdown, volume_led_off_ms))
                .map_err(CapError::other)?;
        }

        // Players.
        let sounds = match crate::player::sounds::start(cfg.clone()) {
            Ok(s) => {
                tracing::info!("sounds lane: Ready");
                Some(s)
            }
            Err(e) => {
                tracing::warn!("sounds lane: Unavailable ({e})");
                None
            }
        };
        let music = match crate::player::music::start(cfg.clone()) {
            Ok(m) => {
                tracing::info!("music lane: Ready");
                Some(m)
            }
            Err(e) => {
                tracing::warn!("music lane: Unavailable ({e})");
                None
            }
        };

        let radio = match crate::player::radio::start(cfg.clone()) {
            Ok(handle) => {
                tracing::info!("radio lane: Ready");
                Some(handle)
            }
            Err(e) => {
                tracing::warn!("radio lane: Unavailable ({e})");
                None
            }
        };

        // Assets.
        let assets = Assets::load(&cfg);
        tracing::info!(loaded = assets.anims.len(), "behavior animations loaded");

        // Assistant secrets are optional at runtime: a missing file only
        // disables the voice flow, leaving long_press as UI-only feedback.
        let assistant_keys = if cfg.assistant_enabled {
            match assistant::load_keys(&cfg) {
                Ok(keys) => {
                    tracing::info!("voice assistant: Ready");
                    Some(Arc::new(keys))
                }
                Err(e) => {
                    tracing::warn!("voice assistant: Disabled ({e})");
                    None
                }
            }
        } else {
            tracing::info!("voice assistant: Disabled by config");
            None
        };
        let assistant_history = Arc::new(Mutex::new(History::new(
            cfg.assistant_history_pairs,
            cfg.assistant_history_idle_min,
        )));
        let weather_cfg = if assistant_keys.is_some() {
            cfg.clone()
        } else {
            Arc::new(Config {
                assistant_weather_refresh_min: 0,
                ..(*cfg).clone()
            })
        };
        let assistant_weather = assistant::weather::WeatherCache::start(weather_cfg);

        // Event bus.
        let (events_tx, events_rx) = mpsc::channel(256);

        // Wake word shares the mic keeper's continuous stream. It is disabled
        // unless both the config flag and assistant keys are present: without
        // keys a trigger could not run the full assistant flow.
        let wakeword_active = Arc::new(AtomicBool::new(true));
        let mut wakeword = None;
        if cfg.assistant_wakeword_enabled {
            if assistant_keys.is_none() {
                tracing::warn!("wake word disabled: assistant keys unavailable");
            } else {
                let events = events_tx.clone();
                let gate = wakeword_active.clone();
                match crate::assistant::wake::WakeWordWatcher::new(
                    &cfg,
                    move || {
                        if events.try_send(DaemonEvent::WakeWord).is_err() {
                            tracing::warn!("wake word event queue full; trigger dropped");
                        }
                    },
                    gate,
                ) {
                    Ok(watcher) => {
                        tracing::info!(model = %cfg.assistant_wakeword_model, "wake word: Ready");
                        wakeword = Some(watcher);
                    }
                    Err(e) => tracing::warn!(error = %e, "wake word: Disabled"),
                }
            }
        } else {
            tracing::info!("wake word: Disabled by config");
        }

        // Touch subsystem threads (spec 5.3: one blocking input thread).
        let active_touch_generation = Arc::new(AtomicU64::new(0));
        let touch = start_touch(&cfg, events_tx.clone(), active_touch_generation.clone());

        // Music volume is not persisted. Establish the in-memory default on
        // the sink at startup; AVRCP may override it after a BT connection.
        apply_pulse_volume(
            volume_state.current,
            &mut volume_state.pactl_available,
            &mut volume_state.last_pulse_applied,
        )
        .await;

        // Keep the hardware mic source unsuspended from startup. Without this
        // the first capture after boot is ~5x quieter and STT returns nothing.
        let mic_keeper_stop = Arc::new(AtomicBool::new(false));
        let mut mic_keeper = None;
        if assistant_keys.is_some() {
            let keeper_cfg = cfg.clone();
            let source = cfg.assistant_mic_source.clone();
            let keeper_stop = mic_keeper_stop.clone();
            let keeper_wake = wakeword;
            match std::thread::Builder::new()
                .name("assistant-mic-keeper".into())
                .spawn(move || {
                    if let Err(e) = assistant::audio::keep_mic_warm(
                        keeper_cfg,
                        source,
                        keeper_stop,
                        keeper_wake,
                    ) {
                        tracing::warn!(error = %e, "assistant mic keeper stopped");
                    }
                }) {
                Ok(handle) => mic_keeper = Some(handle),
                Err(e) => tracing::warn!(error = %e, "assistant mic keeper unavailable"),
            }
        }

        Ok(Orchestrator {
            cfg,
            assets,
            leds,
            led_manager,
            sounds,
            music,
            radio,
            volume: volume_state,
            bt_connected: false,
            pairing_wait_pending: false,
            pairing_window_active: false,
            events_tx,
            events_rx,
            touch: Some(touch),
            active_touch_generation,
            bt_cmds: None,
            led_notify_rx: Some(notify_rx),
            airplay: None,
            assistant_keys,
            assistant_ctx: None,
            assistant_history,
            assistant_restore_play: Arc::new(Mutex::new(None)),
            local_restore_play: Arc::new(Mutex::new(None)),
            assistant_playback_override: Arc::new(AtomicBool::new(false)),
            assistant_weather,
            assistant_duck: Arc::new(AtomicBool::new(false)),
            assistant_level: Arc::new(AtomicU32::new(0)),
            assistant_cancel: None,
            assistant_task: None,
            assistant_mic_keeper_stop: mic_keeper_stop,
            assistant_mic_keeper: mic_keeper,
            wakeword_active,
        })
    }

    /// Run until SIGTERM/SIGINT.
    pub async fn run(mut self) -> CapResult<()> {
        // Bluetooth service task.
        let (bt_event_tx, mut bt_event_rx) = mpsc::channel::<BtEvent>(64);
        let (bt_cmd_tx, bt_cmd_rx) = mpsc::channel::<BtCommand>(32);
        self.bt_cmds = Some(bt_cmd_tx.clone());
        {
            let service = BluezService::new(
                self.cfg.clone(),
                bt_event_tx,
                bt_cmd_rx,
                bt_cmd_tx.clone(),
                self.assistant_duck.clone(),
            );
            tokio::spawn(service.run());
        }

        // AirPlay 1 (RAOP) receiver.
        if self.cfg.airplay_enabled {
            let (ap_tx, mut ap_rx) = mpsc::channel::<AirplayEvent>(64);
            match AirplayService::start(self.cfg.clone(), ap_tx, self.assistant_duck.clone()).await
            {
                Ok(service) => {
                    self.airplay = Some(service);
                    let events = self.events_tx.clone();
                    tokio::spawn(async move {
                        while let Some(ev) = ap_rx.recv().await {
                            if events.send(DaemonEvent::Airplay(ev)).await.is_err() {
                                break;
                            }
                        }
                    });
                }
                Err(e) => {
                    tracing::warn!(error = %e, "AirPlay receiver unavailable");
                }
            }
        }

        // Assistant device commands are acknowledged before TTS starts.
        let (assistant_action_tx, mut assistant_action_rx) =
            mpsc::channel::<(AssistantAction, oneshot::Sender<()>)>(8);

        // Assistant task context is complete only once the BT command channel
        // exists.
        if let Some(keys) = &self.assistant_keys {
            self.assistant_ctx = Some(AssistantContext {
                cfg: self.cfg.clone(),
                keys: keys.clone(),
                led_manager: self.led_manager.clone(),
                ack_anim: self.assets.anim("listening_start"),
                listening_anim: self.assets.anim("listening"),
                thinking_anim: self.assets.anim("thinking_loop"),
                error_anim: self.assets.anim("listening_error"),
                level: self.assistant_level.clone(),
                duck: self.assistant_duck.clone(),
                sounds: self.sounds.as_ref().map(|s| s.control()),
                bt_cmds: Some(bt_cmd_tx.clone()),
                music_tx: self.music.as_ref().map(|m| m.command_sender()),
                music_status: self.music.as_ref().map(|m| m.probe()),
                actions_tx: Some(assistant_action_tx.clone()),
                playback_override: self.assistant_playback_override.clone(),
                weather: self.assistant_weather.clone(),
                history: self.assistant_history.clone(),
                restore_play: self.assistant_restore_play.clone(),
                local_restore_play: self.local_restore_play.clone(),
            });
        }

        // LED notifications bridge (std mpsc -> tokio).
        if let Some(notify_rx) = self.led_notify_rx.take() {
            let events = self.events_tx.clone();
            std::thread::Builder::new()
                .name("led-notify-bridge".into())
                .spawn(move || {
                    for n in notify_rx {
                        if events.try_send(DaemonEvent::Led(n)).is_err() {
                            return;
                        }
                    }
                })
                .map_err(CapError::other)?;
        }

        // Signals (spec 17.6: graceful shutdown).
        let mut sigterm =
            tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())?;
        let mut sigint = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::interrupt())?;

        tracing::info!("capsulad running");
        loop {
            let ev = tokio::select! {
                ev = self.events_rx.recv() => match ev {
                    Some(ev) => ev,
                    None => break,
                },
                ev = bt_event_rx.recv() => match ev {
                    Some(ev) => DaemonEvent::Bluetooth(ev),
                    None => break,
                },
                action = assistant_action_rx.recv() => match action {
                    Some((action, ack)) => {
                        self.handle_assistant_action(action).await;
                        let _ = ack.send(());
                        continue;
                    }
                    None => break,
                },
                _ = sigterm.recv() => {
                    tracing::info!("SIGTERM: graceful shutdown");
                    break;
                }
                _ = sigint.recv() => {
                    tracing::info!("SIGINT: graceful shutdown");
                    break;
                }
            };
            self.handle_event(ev).await;
        }
        self.shutdown_sequence().await;
        Ok(())
    }

    async fn handle_event(&mut self, ev: DaemonEvent) {
        match ev {
            DaemonEvent::Gesture(g) => self.on_gesture(g).await,
            DaemonEvent::MicSwitch(m) => self.on_mic(m).await,
            DaemonEvent::Bluetooth(b) => self.on_bt(b).await,
            DaemonEvent::Airplay(a) => self.on_airplay(a).await,
            DaemonEvent::Led(n) => {
                tracing::debug!(?n, "led notify");
                // `BT_intro` plays once; only after it releases the LEDs may
                // the looped `BT_waiting` take over (spec 16.2).
                if matches!(
                    n,
                    LedNotify::Finished {
                        owner: LedOwner::PairingIntro,
                        ..
                    }
                ) && self.pairing_wait_pending
                {
                    self.start_pairing_wait();
                }
            }
            DaemonEvent::InputLost(what) => {
                tracing::warn!(%what, "input device lost; restarting touch subsystem");
                self.restart_touch();
            }
            DaemonEvent::WakeWord => {
                tracing::info!("wake word trigger");
                self.trigger_assistant();
            }
        }
    }

    // ---------------- gestures (behavior table, spec 16.2) ----------------

    /// Drop bookkeeping for a turn that already ended; otherwise a later tap
    /// would look like an active assistant and swallow its normal behavior.
    fn reap_assistant(&mut self) {
        if self
            .assistant_task
            .as_ref()
            .is_some_and(|h| h.is_finished())
        {
            self.assistant_task.take();
            self.assistant_cancel.take();
        }
    }

    /// Interrupt an in-flight assistant turn. The task is deliberately NOT
    /// aborted: `assistant::run` must still run its cleanup (unduck A2DP and
    /// restore the baseline music state) once the blocking stage sees cancel.
    fn cancel_assistant(&mut self, reason: &str) -> bool {
        if self.assistant_task.is_none() {
            return false;
        }
        if let Some(cancel) = self.assistant_cancel.take() {
            cancel.store(true, Ordering::SeqCst);
        }
        // Dropping the AbortHandle does not abort the task.
        self.assistant_task.take();
        if let Some(sounds) = &self.sounds {
            sounds.clear();
        }
        self.led_manager.clear_owner(LedOwner::Gesture);
        self.led_manager.clear_owner(LedOwner::Assistant);
        tracing::info!(reason, "assistant cancelled");
        true
    }

    async fn on_gesture(&mut self, g: Gesture) {
        tracing::debug!(?g, "gesture");
        self.reap_assistant();
        match g {
            Gesture::Tap => {
                // A simple tap is the universal "stop talking" gesture: it
                // must not also send Pause to the music source.
                if self.cancel_assistant("tap") {
                    return;
                }
                self.stop_radio();
                self.media_cmd(AvrcpCommand::Pause, MusicCommand::Pause)
                    .await;
                self.play_anim(LedOwner::Gesture, "pause_track", false, None);
            }
            Gesture::DoubleTap => {
                self.stop_radio();
                self.media_cmd(AvrcpCommand::Play, MusicCommand::Toggle)
                    .await;
                self.play_anim(LedOwner::Gesture, "start_track", false, None);
            }
            Gesture::TripleTap => {
                // A new triple tap is an explicit policy close: stop the old
                // pairing visual and tell the BT service to leave pairing mode
                // before opening a fresh window.
                self.close_pairing_window();
                self.start_pairing().await;
            }
            Gesture::MultiTap { count } => {
                tracing::debug!(count, "multi tap: no behavior in v1");
            }
            Gesture::Swipe { direction } => {
                use crate::touch::Direction::*;
                match direction {
                    // Device report 2026-11-21: right swipe = next track,
                    // left swipe = previous (was mirrored before).
                    Right => {
                        self.stop_radio();
                        self.media_cmd(AvrcpCommand::Next, MusicCommand::Next).await;
                        self.play_anim(LedOwner::Gesture, "next_track", false, None);
                    }
                    Left => {
                        self.stop_radio();
                        self.media_cmd(AvrcpCommand::Prev, MusicCommand::Prev).await;
                        self.play_anim(LedOwner::Gesture, "prev_track", false, None);
                    }
                    Up | Down => {
                        tracing::debug!("vertical swipe: no behavior in v1");
                    }
                }
            }
            Gesture::LongPress => self.trigger_assistant(),
            Gesture::Rotate {
                phase, total_deg, ..
            } => {
                self.on_rotate(phase, total_deg).await;
            }
        }
    }

    /// Shared assistant trigger for `long_press` and the wake word. The whole
    /// acknowledgement, ducking, STT/LLM/TTS and cleanup flow is identical for
    /// both sources.
    fn trigger_assistant(&mut self) {
        self.reap_assistant();
        // The acknowledgement belongs to the assistant, not to a gesture:
        // Gesture is lower priority than BT/pairing effects and would be
        // dropped while those own the LEDs.
        self.play_anim(LedOwner::Assistant, "listening_start", false, None);
        tracing::info!("assistant trigger LED acknowledgement started");
        let Some(ctx) = self.assistant_ctx.clone() else {
            // No keys / disabled: keep UI-only feedback.
            self.play_sound(SND_LISTENING_START, false);
            return;
        };

        // A new trigger supersedes the previous answer. Release the wake gate
        // first: abort() skips the old task's cleanup, so its wrapper cannot
        // reopen it.
        self.wakeword_active.store(true, Ordering::SeqCst);
        if let Some(old) = self.assistant_cancel.take() {
            old.store(true, Ordering::SeqCst);
        }
        if let Some(handle) = self.assistant_task.take() {
            handle.abort();
        }
        // abort() skips assistant::run cleanup, so a previous dynamic
        // listening run can keep the Assistant owner alive and mute the new
        // acknowledgement. Clear it explicitly.
        self.led_manager.clear_owner(LedOwner::Assistant);
        // Stop any in-flight UI/answer sound, but keep the queued marker so
        // the acknowledgement below is not swallowed.
        if let Some(sounds) = &self.sounds {
            sounds.clear();
        }
        self.play_sound(SND_LISTENING_START, false);

        self.wakeword_active.store(false, Ordering::SeqCst);
        let wake_gate = self.wakeword_active.clone();
        let cancel = Arc::new(AtomicBool::new(false));
        let task_cancel = cancel.clone();
        let handle = tokio::spawn(async move {
            if let Err(e) = assistant::run(ctx, task_cancel).await {
                tracing::debug!(error = %e, "assistant turn ended with an error");
            }
            // The wake watcher skipped inference during the turn; it resets
            // its score history when this gate opens again.
            wake_gate.store(true, Ordering::SeqCst);
        });
        self.assistant_task = Some(handle.abort_handle());
        self.assistant_cancel = Some(cancel);
    }

    async fn on_rotate(&mut self, phase: RotatePhase, total_deg: f64) {
        let cfg = self.cfg.clone();
        match phase {
            RotatePhase::Start => {
                self.volume.at_start = Some(self.volume.current);
                self.volume.cumulative_deg = 0.0;
                self.volume.mark_sound_step(self.volume.current);
            }
            RotatePhase::Move => {
                if self.volume.at_start.is_none() {
                    self.volume.at_start = Some(self.volume.current);
                    self.volume.mark_sound_step(self.volume.current);
                }
                // The sign is already folded into total_deg by the recognizer;
                // CW/CCW mapping is a device constant, not a config knob.
                self.volume.cumulative_deg = total_deg;
                let target = self.volume.target(&cfg);
                self.volume.current = target;
                if target > 0 {
                    self.volume.last_nonzero = Some(target);
                }

                // LED: live volume seek frame (spec 16.2: `volume`; 0% ->
                // `volume_mute`). This runs in both routes — the source owns
                // the audible level when BT is connected, but the user still
                // sees the volume gesture feedback.
                if target == 0 {
                    self.play_anim(LedOwner::Volume, "volume_mute", false, None);
                } else {
                    self.show_volume_frame(target);
                }
                // Re-arm the off timer on every frame. A trailing Move that
                // arrives after RotateEnd (or a lost End) must not leave the
                // volume indicator stuck lit: generation-bound timers make
                // only the newest one effective.
                let cfg_led_off = cfg.volume_led_off_ms;
                self.led_manager.off_after(LedOwner::Volume, cfg_led_off);

                // Sound: once per crossed 10% step (0, 10, 20, ...). A 247 ms
                // asset must not overlap itself; SoundsLane coalescing still
                // drops requests arriving faster than 280 ms.
                if self.volume.crossed_sound_step(target) {
                    self.play_sound(SND_VOLUME_TOUCH, true);
                }

                // Actual volume: AVRCP writes to the source while BT is
                // connected, otherwise the local PulseAudio sink. Both are
                // throttled with the same gesture update interval.
                if self.volume.last_apply.elapsed() >= Duration::from_millis(cfg.volume_update_ms) {
                    self.apply_volume(target).await;
                    self.volume.last_apply = Instant::now();
                }
            }
            RotatePhase::End => {
                self.on_rotate_end().await;
            }
        }
    }

    /// Rotate end: no persistence (the source remembers AVRCP volume and touch
    /// changes are session-local). Ensure the final value reaches the active
    /// route, then schedule the LED off. There is deliberately no trailing
    /// tick — the sounds lane drops feedback requests that arrive after the
    /// turn.
    async fn on_rotate_end(&mut self) {
        let cfg = self.cfg.clone();
        let target = self.volume.current;
        self.apply_volume(target).await;
        tracing::info!(mus_volume = target, "rotate finished");
        self.led_manager
            .off_after(LedOwner::Volume, cfg.volume_led_off_ms);
        self.volume.at_start = None;
        self.volume.cumulative_deg = 0.0;
        self.volume.last_sound_step = None;
    }

    /// Apply a gesture volume to the current route.
    async fn apply_volume(&mut self, pct: u32) {
        if self.bt_connected {
            if let Some(bt) = &self.bt_cmds
                && bt.try_send(BtCommand::SetVolume { pct }).is_err()
            {
                tracing::debug!(pct, "BT volume command queue full; skipping frame");
            }
        } else {
            apply_pulse_volume(
                pct,
                &mut self.volume.pactl_available,
                &mut self.volume.last_pulse_applied,
            )
            .await;
        }
    }

    /// Voice-driven volume change: same route and feedback as the rotate
    /// gesture, but with an absolute or relative target from the model.
    async fn voice_set_volume(&mut self, pct: u32) {
        self.volume.current = pct;
        if pct == 0 {
            self.play_anim(LedOwner::Volume, "volume_mute", false, None);
        } else {
            self.volume.last_nonzero = Some(pct);
            self.show_volume_frame(pct);
            self.play_sound(SND_VOLUME_TOUCH, true);
        }
        self.volume.last_sound_step = Some(pct / 10);
        self.led_manager
            .off_after(LedOwner::Volume, self.cfg.volume_led_off_ms);
        self.apply_volume(pct).await;
        tracing::info!(mus_volume = pct, "assistant volume command applied");
    }

    /// An explicit local playback command ends internet radio so the two
    /// sources cannot feed the default sink at the same time.
    fn stop_radio(&self) {
        if let Some(radio) = &self.radio {
            radio.send(RadioCommand::Stop);
        }
    }

    /// Execute a device command selected by the assistant. Playback commands
    /// mark an override so the assistant's cleanup does not undo the user's
    /// explicit choice.
    async fn handle_assistant_action(&mut self, action: AssistantAction) {
        match action {
            AssistantAction::SetVolume { level } => self.voice_set_volume(u32::from(level)).await,
            AssistantAction::AdjustVolume { delta } => {
                let target = (self.volume.current as i32 + i32::from(delta)).clamp(0, 100);
                self.voice_set_volume(target as u32).await;
            }
            AssistantAction::Mute => {
                if self.volume.current > 0 {
                    self.volume.last_nonzero = Some(self.volume.current);
                }
                self.voice_set_volume(0).await;
            }
            AssistantAction::Unmute => {
                let target = self
                    .volume
                    .last_nonzero
                    .unwrap_or(self.cfg.mus_volume_default);
                self.voice_set_volume(target).await;
            }
            AssistantAction::Play => {
                self.assistant_playback_override
                    .store(true, Ordering::SeqCst);
                self.stop_radio();
                self.media_cmd(AvrcpCommand::Play, MusicCommand::Toggle)
                    .await;
                self.play_anim(LedOwner::Gesture, "start_track", false, None);
            }
            AssistantAction::Pause => {
                self.assistant_playback_override
                    .store(true, Ordering::SeqCst);
                self.stop_radio();
                self.media_cmd(AvrcpCommand::Pause, MusicCommand::Pause)
                    .await;
                self.play_anim(LedOwner::Gesture, "pause_track", false, None);
            }
            AssistantAction::NextTrack => {
                self.assistant_playback_override
                    .store(true, Ordering::SeqCst);
                self.stop_radio();
                self.media_cmd(AvrcpCommand::Next, MusicCommand::Next).await;
                self.play_anim(LedOwner::Gesture, "next_track", false, None);
            }
            AssistantAction::PreviousTrack => {
                self.assistant_playback_override
                    .store(true, Ordering::SeqCst);
                self.stop_radio();
                self.media_cmd(AvrcpCommand::Prev, MusicCommand::Prev).await;
                self.play_anim(LedOwner::Gesture, "prev_track", false, None);
            }
            AssistantAction::PlayRadio { channel } => {
                self.assistant_playback_override
                    .store(true, Ordering::SeqCst);
                // Radio takes over the speaker. Pause a connected phone and
                // stop the local queue so nothing else feeds the sink.
                if let Some(bt) = &self.bt_cmds {
                    let _ = bt.try_send(BtCommand::Media(AvrcpCommand::Pause));
                }
                if let Some(music) = &self.music {
                    music.send(MusicCommand::Stop);
                }
                if let Some(radio) = &self.radio {
                    radio.send(RadioCommand::Play { channel });
                }
                self.play_anim(LedOwner::Gesture, "start_track", false, None);
            }
        }
        tracing::info!(?action, "assistant action handled");
    }

    async fn on_airplay(&mut self, ev: AirplayEvent) {
        match ev {
            AirplayEvent::ClientConnected { addr } => {
                tracing::info!(%addr, "AirPlay client connected");
            }
            AirplayEvent::ClientDisconnected { addr } => {
                tracing::info!(%addr, "AirPlay client disconnected");
            }
            AirplayEvent::VolumeDb(db) => {
                let pct = airplay::volume_db_to_pct(db);
                tracing::debug!(db, pct, "AirPlay volume");
                self.volume.current = pct;
                apply_pulse_volume(
                    self.volume.current,
                    &mut self.volume.pactl_available,
                    &mut self.volume.last_pulse_applied,
                )
                .await;
                if self.volume.current == 0 {
                    self.play_anim(LedOwner::Volume, "volume_mute", false, None);
                } else {
                    self.show_volume_frame(self.volume.current);
                }
                self.led_manager
                    .off_after(LedOwner::Volume, self.cfg.volume_led_off_ms);
            }
            AirplayEvent::Error(msg) => {
                tracing::warn!(error = %msg, "AirPlay error");
            }
        }
    }

    // ------------------------------- mic ---------------------------------

    async fn on_mic(&mut self, ev: crate::touch::mic::MicSwitchEvent) {
        tracing::info!(state = %ev.state, "mic switch");
        match ev.state {
            MicState::On => {
                self.play_anim(LedOwner::Gesture, "mic_on", false, None);
                self.play_sound(crate::daemon::actions::SND_MIC_ON, false);
            }
            MicState::Off => {
                self.play_anim(LedOwner::Gesture, "mic_off", false, None);
                self.play_sound(crate::daemon::actions::SND_MIC_OFF, false);
            }
        }
    }

    // ---------------------------- bluetooth ------------------------------

    async fn on_bt(&mut self, ev: BtEvent) {
        match ev {
            BtEvent::DeviceConnected { path, name } => {
                tracing::info!(%path, %name, "BT device connected");
                self.bt_connected = true;
                self.volume.last_pulse_applied = None;
                // ACL `Connected` arrives before Just Works finishes. Stop the
                // waiting visual, but never close the pairing policy here: the
                // BT service owns the 10 s connect grace and closes the window
                // itself on its timer or on `A2dpConfigured`.
                self.stop_pairing_visuals();
                self.play_anim(
                    LedOwner::BtEvent,
                    "BT_connected",
                    false,
                    self.anim_total_ms("BT_connected"),
                );
                self.play_sound(SND_BT_CONNECTED, false);
            }
            BtEvent::DeviceDisconnected { path, name } => {
                tracing::info!(%path, %name, "BT device disconnected");
                self.bt_connected = false;
                self.volume.last_pulse_applied = None;
                self.play_anim(
                    LedOwner::BtEvent,
                    "BT_disconnected",
                    false,
                    self.anim_total_ms("BT_disconnected"),
                );
                self.play_sound(SND_BT_DISCONNECTED, false);
            }
            BtEvent::PairingWindowClosed { timed_out } => {
                tracing::info!(timed_out, "pairing window closed");
                // The service already closed the window; the mirrored off is
                // idempotent there and keeps our local policy flag honest.
                self.close_pairing_window();
                // Waiting loop is preempted by a short BtEvent off; only if no
                // device connected anim took over (it has higher priority).
                self.play_anim(
                    LedOwner::BtEvent,
                    "BT_disconnected",
                    false,
                    self.anim_total_ms("BT_disconnected"),
                );
            }
            BtEvent::BluetoothdLost => {
                tracing::warn!("bluetoothd lost; service reconnecting");
                self.bt_connected = false;
                self.volume.last_pulse_applied = None;
            }
            BtEvent::A2dpActive(active) => {
                tracing::info!(active, "A2DP transport");
            }
            BtEvent::VolumeChanged { pct } => {
                // AVRCP absolute volume from the phone. Mirror it in memory and
                // in PulseAudio, but do not persist: the BT source is the
                // authority for its own music volume.
                tracing::info!(pct, "BT absolute volume");
                self.volume.current = pct.clamp(0, 100);
                apply_pulse_volume(
                    self.volume.current,
                    &mut self.volume.pactl_available,
                    &mut self.volume.last_pulse_applied,
                )
                .await;
                if self.volume.current == 0 {
                    self.play_anim(LedOwner::Volume, "volume_mute", false, None);
                } else {
                    self.show_volume_frame(self.volume.current);
                }
                self.led_manager
                    .off_after(LedOwner::Volume, self.cfg.volume_led_off_ms);
            }
            BtEvent::AvrcpResult { command, delivered } => {
                if !delivered {
                    // Fallback to the local queue (spec 16.1 step 3).
                    tracing::debug!(?command, "AVRCP unavailable; local music route");
                    let cmd = match command {
                        AvrcpCommand::Play => MusicCommand::Toggle,
                        AvrcpCommand::Pause => MusicCommand::Pause,
                        AvrcpCommand::Next => MusicCommand::Next,
                        AvrcpCommand::Prev => MusicCommand::Prev,
                    };
                    if let Some(music) = &self.music {
                        music.send(cmd);
                    } else {
                        tracing::debug!("music lane unavailable; media command ignored");
                    }
                }
            }
        }
    }

    async fn media_cmd(&mut self, avrcp: AvrcpCommand, local: MusicCommand) {
        // Route via the Bluetooth service; the fallback event arrives
        // asynchronously (spec 16.1).
        if let Some(bt) = &self.bt_cmds {
            let _ = bt.try_send(BtCommand::Media(avrcp));
        } else if let Some(music) = &self.music {
            music.send(local);
        }
    }

    async fn start_pairing(&mut self) {
        // Sounds: intro FIFO (spec 14.4): pairing intro then waiting.
        self.play_sound(crate::daemon::actions::SND_BT_INTRO, false);
        self.play_sound(SND_BT_WAITING, false);
        // LEDs: BT_intro once, then BT_waiting loop (spec 16.2). The manager
        // now releases ownership on `Finished`, so the lower-priority waiting
        // run is no longer dropped while the intro still "owns" the LEDs.
        let intro_ms = self.anim_total_ms("BT_intro");
        self.pairing_wait_pending = intro_ms.is_some();
        self.pairing_window_active = true;
        self.play_anim(LedOwner::PairingIntro, "BT_intro", false, intro_ms);
        if !self.pairing_wait_pending {
            // No intro asset: start the loop right away.
            self.start_pairing_wait();
        }
    }

    /// Enter the looped pairing visual and open the Bluetooth pairing window.
    /// Called from the intro's `Finished` notification, not from a fixed sleep.
    fn start_pairing_wait(&mut self) {
        if !self.pairing_wait_pending {
            return;
        }
        self.pairing_wait_pending = false;
        self.play_anim(LedOwner::PairingWaiting, "BT_waiting", true, None);
        if let Some(bt) = &self.bt_cmds
            && let Err(e) = bt.try_send(BtCommand::PairingOn {
                timeout: Duration::from_secs(self.cfg.pairing_timeout_s),
            })
        {
            tracing::warn!(error = %e, "pairing window command rejected");
        }
    }

    /// Stop the pairing visuals only. This is deliberately policy-free:
    /// `DeviceConnected` is not a reason to close the pairing window, because
    /// Just Works still needs the Bluetooth service's connect grace.
    fn stop_pairing_visuals(&mut self) {
        clear_pairing_visuals(&mut self.pairing_wait_pending, &self.led_manager);
    }

    /// Explicit policy close (new triple tap or a window the service already
    /// closed). The mirrored `PairingOff` is idempotent in the BT service, so
    /// it cannot start a second close cycle.
    fn close_pairing_window(&mut self) {
        send_pairing_off(&mut self.pairing_window_active, self.bt_cmds.as_ref());
        self.stop_pairing_visuals();
    }

    // ------------------------------ helpers ------------------------------

    fn play_anim(&self, owner: LedOwner, name: &str, loop_flag: bool, off_after_ms: Option<u64>) {
        let Some(anim) = self.assets.anim(name) else {
            tracing::debug!(animation = name, "animation unavailable; effect skipped");
            return;
        };
        self.led_manager
            .run_animation(owner, anim, loop_flag, off_after_ms);
    }

    fn anim_total_ms(&self, name: &str) -> Option<u64> {
        self.assets.anim(name).map(|a| a.total.as_millis() as u64)
    }

    /// Volume indicator frame via seek into volume.json (spec 10.3/16.2).
    fn show_volume_frame(&self, pct: u32) {
        let Some(anim) = self.assets.anim("volume") else {
            // No volume.json: fall back to progress ring.
            self.leds_progress(pct);
            return;
        };
        let frame_idx = timeline::seek_index(&anim, pct as f64);
        if let Some(frame) = anim.frames.get(frame_idx) {
            self.led_manager.volume_frame(frame.colors);
        }
    }

    fn leds_progress(&self, pct: u32) {
        let _ = self.leds.progress(pct as f64, crate::led::render::WHITE);
    }

    fn play_sound(&self, name: &str, coalesce: bool) {
        let Some(sounds) = &self.sounds else {
            tracing::debug!(sound = name, "sounds lane unavailable; sound skipped");
            return;
        };
        if !self.assets.has_sound(name) {
            return;
        }
        let req = if coalesce {
            crate::player::commands::SoundRequest::coalesce(name)
        } else {
            crate::player::commands::SoundRequest::new(name)
        };
        sounds.play(req);
    }

    /// Signal the current readers to exit. The generation counter is bumped by
    /// `restart_touch()` so late events from this generation cannot reach the
    /// daemon bus even before the threads finish.
    fn stop_touch(&mut self) {
        if let Some(touch) = self.touch.take() {
            touch.stop();
        }
    }

    /// Explicitly stop the old supervisor before starting a fresh one. No
    /// fixed sleep: the shutdown flag and generation filter handle the brief
    /// overlap while blocking readers notice the flag.
    fn restart_touch(&mut self) {
        self.stop_touch();
        let cfg = self.cfg.clone();
        let events = self.events_tx.clone();
        let generation = self.active_touch_generation.clone();
        self.touch = Some(start_touch(&cfg, events, generation));
    }

    async fn shutdown_sequence(&mut self) {
        tracing::info!("shutting down");
        self.stop_touch();
        // Bounded: the BT task can be mid-D-Bus call; never hang Ctrl-C on it
        // (device report 2026-11-21).
        if let Some(bt) = &self.bt_cmds {
            let _ = tokio::time::timeout(Duration::from_millis(1500), bt.send(BtCommand::Shutdown))
                .await;
        }
        if let Some(ap) = self.airplay.take() {
            let _ = tokio::time::timeout(Duration::from_millis(1500), ap.stop()).await;
        }
        // Music volume stays in memory; sys_volume lives in its own file and
        // is owned by the operator, so nothing to persist here.
        if let Some(cancel) = self.assistant_cancel.take() {
            cancel.store(true, Ordering::SeqCst);
        }
        if let Some(handle) = self.assistant_task.take() {
            handle.abort();
        }
        self.assistant_mic_keeper_stop.store(true, Ordering::SeqCst);
        self.assistant_weather.stop();
        self.wakeword_active.store(true, Ordering::SeqCst);
        if let Some(handle) = self.assistant_mic_keeper.take() {
            // `pa_simple_read` blocks while audio flows; detaching is enough
            // because the process is exiting right after this sequence.
            drop(handle);
        }
        self.assistant_duck.store(false, Ordering::SeqCst);
        self.assistant_level.store(0, Ordering::SeqCst);
        if let Some(radio) = self.radio.take() {
            radio.shutdown();
        }
        if let Some(music) = self.music.take() {
            music.shutdown();
        }
        if let Some(sounds) = self.sounds.take() {
            sounds.shutdown();
        }
        self.led_manager.off_now();
    }
}

/// Apply sink volume via `pactl set-sink-volume @DEFAULT_SINK@ N%`
/// (spec 12.6): Command (no shell), exit status checked, errors logged but
/// never fatal; unavailable pactl degrades to `volume control unavailable`.
async fn apply_pulse_volume(pct: u32, available: &mut bool, last_applied: &mut Option<u32>) {
    let pct = pct.clamp(0, 100);
    if !*available || *last_applied == Some(pct) {
        return;
    }
    match tokio::process::Command::new("pactl")
        .args(["set-sink-volume", "@DEFAULT_SINK@", &format!("{pct}%")])
        .output()
        .await
    {
        Ok(out) if out.status.success() => {
            *last_applied = Some(pct);
        }
        Ok(out) => {
            *last_applied = None;
            let stderr = String::from_utf8_lossy(&out.stderr);
            if stderr.contains("No such file or directory") || stderr.contains("not found") {
                tracing::warn!("volume control unavailable (pactl failed)");
                *available = false;
            } else {
                tracing::warn!(%stderr, "pactl set-sink-volume failed");
            }
        }
        Err(e) => {
            *last_applied = None;
            tracing::warn!(error = %e, "volume control unavailable (pactl missing?)");
            *available = false;
        }
    }
}

/// Shared shutdown flag for one generation of touch/mic readers.
struct TouchSupervisor {
    generation: u64,
    shutdown: Arc<AtomicBool>,
}

impl TouchSupervisor {
    fn stop(&self) {
        tracing::debug!(generation = self.generation, "stopping touch readers");
        self.shutdown.store(true, Ordering::SeqCst);
    }
}

/// Bridge one std event into the daemon bus only while its generation is
/// current. A late `DeviceLost` from a replaced reader must not trigger
/// another rescan.
fn forward_touch_event(
    active_generation: &AtomicU64,
    generation: u64,
    ev: TouchStreamEvent,
    events: &mpsc::Sender<DaemonEvent>,
) -> bool {
    if active_generation.load(Ordering::SeqCst) != generation {
        return false;
    }
    let out = match ev {
        TouchStreamEvent::Gesture(g) => Some(DaemonEvent::Gesture(g)),
        TouchStreamEvent::Mic(m) => Some(DaemonEvent::MicSwitch(m)),
        TouchStreamEvent::DeviceLost(what) => Some(DaemonEvent::InputLost(what)),
    };
    let Some(out) = out else {
        return true;
    };
    events.try_send(out).is_ok()
}

/// Start touch + mic reader threads; events forwarded into the daemon bus.
/// The returned handle owns the shutdown flag for this generation.
fn start_touch(
    cfg: &Arc<Config>,
    events: mpsc::Sender<DaemonEvent>,
    active_generation: Arc<AtomicU64>,
) -> TouchSupervisor {
    let generation = active_generation.fetch_add(1, Ordering::SeqCst) + 1;
    let (tx, rx) = mpsc_std();
    let cfg2 = cfg.clone();
    let shutdown = Arc::new(AtomicBool::new(false));
    let supervisor_shutdown = shutdown.clone();
    std::thread::Builder::new()
        .name("touch-supervisor".into())
        .spawn(move || {
            let cfg = cfg2;
            let disc = match discover(&cfg.input_dir) {
                Ok(d) => d,
                Err(e) => {
                    let _ = tx.send(TouchStreamEvent::DeviceLost(format!(
                        "input discovery failed: {e}"
                    )));
                    return;
                }
            };
            if let Some(touch) = &disc.touch {
                tracing::info!(path = %touch.path.display(), name = %touch.name,
                    "touch device: Ready");
                spawn_touch_reader(
                    touch.clone(),
                    (*cfg).clone(),
                    tx.clone(),
                    supervisor_shutdown.clone(),
                );
            } else {
                tracing::warn!("touch device: Unavailable (no hy46 match)");
            }
            if let Some(mic) = &disc.mic {
                tracing::info!(path = %mic.path.display(), name = %mic.name,
                    "mic switch: Ready");
                spawn_mic_reader(mic.clone(), tx.clone(), supervisor_shutdown.clone());
            } else {
                tracing::warn!("mic switch: Unavailable (no gpio-keys match)");
            }
            drop(tx); // supervisor done; readers keep their clones
        })
        .expect("spawn touch supervisor");

    // Bridge std mpsc -> tokio bus.
    std::thread::Builder::new()
        .name("touch-bridge".into())
        .spawn(move || {
            for ev in rx {
                if !forward_touch_event(&active_generation, generation, ev, &events) {
                    return;
                }
            }
        })
        .expect("spawn touch bridge");

    TouchSupervisor {
        generation,
        shutdown,
    }
}

type StdSender<T> = std::sync::mpsc::Sender<T>;
type StdReceiver<T> = std::sync::mpsc::Receiver<T>;

fn mpsc_std() -> (StdSender<TouchStreamEvent>, StdReceiver<TouchStreamEvent>) {
    std::sync::mpsc::channel()
}

/// `--check` support: probe all subsystems without starting them.
///
/// LED, input devices and required assets are mandatory: their absence means
/// the daemon cannot do its job, so `--check` exits non-zero. Assistant keys
/// are informational — the rest of the speaker still works without them.
pub fn check(cfg: &Config) -> CapResult<()> {
    let leds = crate::led::Leds::from_config(cfg)
        .map_err(|e| CapError::Config(format!("led subsystem unavailable: {e}")))?;
    println!("led: Ready ({})", leds.describe());

    let assets = Assets::load(cfg);
    println!(
        "animations: {}/{} loaded",
        assets.anims.len(),
        crate::daemon::actions::BEHAVIOR_ANIMATIONS.len()
    );
    for name in crate::daemon::actions::BEHAVIOR_ANIMATIONS {
        if !assets.anims.contains_key(name) {
            return Err(CapError::InvalidAsset(
                format!("{name}.json"),
                "required behavior animation missing".into(),
            ));
        }
    }
    for (label, sound) in [
        ("pairing intro", crate::daemon::actions::SND_BT_INTRO),
        ("pairing waiting", crate::daemon::actions::SND_BT_WAITING),
        ("connected", crate::daemon::actions::SND_BT_CONNECTED),
        ("disconnected", crate::daemon::actions::SND_BT_DISCONNECTED),
        ("volume touch", SND_VOLUME_TOUCH),
        ("listening", crate::daemon::actions::SND_LISTENING_START),
        ("mic on", crate::daemon::actions::SND_MIC_ON),
        ("mic off", crate::daemon::actions::SND_MIC_OFF),
    ] {
        if assets.has_sound(sound) {
            println!("sound {label}: present ({sound})");
        } else {
            return Err(CapError::InvalidAsset(
                sound.to_string(),
                format!("required sound missing ({label})"),
            ));
        }
    }

    let disc = discover(&cfg.input_dir)
        .map_err(|e| CapError::Config(format!("input discovery failed: {e}")))?;
    let Some(touch) = disc.touch else {
        return Err(CapError::Config(
            "touch device unavailable: no hy46 input found".into(),
        ));
    };
    let Some(mic) = disc.mic else {
        return Err(CapError::Config(
            "mic switch unavailable: no gpio-keys input found".into(),
        ));
    };
    println!("touch: Ready ({}: {})", touch.path.display(), touch.name);
    println!("mic: Ready ({}: {})", mic.path.display(), mic.name);

    // Assistant: report key availability without printing any secret. Missing
    // keys are informational: only the assistant feature is degraded.
    if cfg.assistant_enabled {
        match assistant::load_keys(cfg) {
            Ok(_) => println!(
                "voice assistant: keys present (stt {}, llm {}, tts {})",
                cfg.assistant_stt_language, cfg.assistant_llm_model, cfg.assistant_tts_model
            ),
            Err(e) => println!("voice assistant: unavailable ({e})"),
        }
    } else {
        println!("voice assistant: disabled by config");
    }

    // Wake word is informational like assistant keys: missing model files
    // degrade only this trigger, not the rest of the speaker.
    if cfg.assistant_wakeword_enabled {
        match crate::assistant::wake::probe(cfg) {
            Ok(()) => println!(
                "wake word: ready ({} in {})",
                cfg.assistant_wakeword_model,
                cfg.assistant_wakeword_dir().display()
            ),
            Err(e) => println!("wake word: unavailable ({e})"),
        }
    } else {
        println!("wake word: disabled by config");
    }
    println!("mus_volume: {} (in-memory default)", cfg.mus_volume_default);
    println!("sys_volume: {}", crate::config::load_sys_volume(cfg));
    println!("check: OK");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn volume_sound_plays_once_per_crossed_ten_percent_step() {
        let cfg = Config::default();
        let mut v = VolumeState::new(&cfg);
        // First frame establishes the baseline: no click at 43%.
        v.mark_sound_step(43);
        assert!(!v.crossed_sound_step(45));
        assert!(!v.crossed_sound_step(49));
        assert!(v.crossed_sound_step(50)); // crossed 50
        assert!(!v.crossed_sound_step(55));
        assert!(v.crossed_sound_step(41)); // crossed 50 downwards, skips 40
        assert!(v.crossed_sound_step(0)); // crossed 10 and 0: one sound
        assert!(!v.crossed_sound_step(0)); // clamped, no new boundary
        // A new rotate re-baselines at the current level.
        v.last_sound_step = None;
        assert!(!v.crossed_sound_step(37));
        assert!(!v.crossed_sound_step(39));
        assert!(v.crossed_sound_step(40));
    }

    #[test]
    fn two_full_turns_span_full_music_volume() {
        let cfg = Config::default();
        assert_eq!(cfg.volume_deg_per_percent, 7.2);
        let mut v = VolumeState::new(&cfg);
        v.at_start = Some(20);
        v.cumulative_deg = 720.0; // two clockwise turns
        assert_eq!(v.target(&cfg), 100);
        v.cumulative_deg = -720.0;
        assert_eq!(v.target(&cfg), 0, "clamped at zero");
        // Without an active rotate gesture the level is untouched.
        v.at_start = None;
        v.cumulative_deg = 720.0;
        assert_eq!(v.target(&cfg), v.current);
    }

    fn dry_led_manager() -> Arc<LedManager> {
        let cfg = Config {
            led_dry: true,
            ..Config::default()
        };
        let leds = Arc::new(crate::led::Leds::from_config(&cfg).expect("dry LEDs"));
        let (notify_tx, _notify_rx) = std::sync::mpsc::channel();
        LedManager::new(leds, notify_tx)
    }

    /// Regression: an ACL `Connected` during pairing must stop only the
    /// waiting animation. Sending `PairingOff` here used to kill the BT
    /// service's 10 s Just Works grace immediately.
    #[test]
    fn device_connect_stops_visuals_without_closing_pairing_policy() {
        let (bt_tx, mut bt_rx) = mpsc::channel::<BtCommand>(4);
        let manager = dry_led_manager();
        let mut wait_pending = true;
        let window_active = true;

        clear_pairing_visuals(&mut wait_pending, &manager);

        assert!(
            !wait_pending,
            "waiting animation must be stopped on connect"
        );
        assert!(
            window_active,
            "connect must not clear the policy flag; the grace timer owns it"
        );
        assert!(
            bt_rx.try_recv().is_err(),
            "DeviceConnected must never send PairingOff"
        );
        drop(bt_tx);
    }

    #[test]
    fn explicit_pairing_close_sends_command_once() {
        let (bt_tx, mut bt_rx) = mpsc::channel(4);
        let manager = dry_led_manager();
        let mut wait_pending = true;
        let mut window_active = true;

        send_pairing_off(&mut window_active, Some(&bt_tx));
        clear_pairing_visuals(&mut wait_pending, &manager);

        assert!(!window_active);
        assert!(!wait_pending);
        assert!(matches!(bt_rx.try_recv(), Ok(BtCommand::PairingOff)));
        assert!(bt_rx.try_recv().is_err(), "close must be idempotent");
    }

    /// A late `DeviceLost` from a replaced reader must not trigger another
    /// rescan loop; only the current generation reaches the daemon bus.
    #[test]
    fn stale_generation_device_lost_is_dropped() {
        let active = Arc::new(AtomicU64::new(2));
        let (events_tx, mut events_rx) = mpsc::channel(4);

        assert!(!forward_touch_event(
            &active,
            1,
            TouchStreamEvent::DeviceLost("old reader".into()),
            &events_tx,
        ));
        assert!(events_rx.try_recv().is_err());

        assert!(forward_touch_event(
            &active,
            2,
            TouchStreamEvent::DeviceLost("current reader".into()),
            &events_tx,
        ));
        assert!(matches!(
            events_rx.try_recv(),
            Ok(DaemonEvent::InputLost(what)) if what == "current reader"
        ));
    }

    #[test]
    fn touch_supervisor_stop_signals_current_readers() {
        let shutdown = Arc::new(AtomicBool::new(false));
        let supervisor = TouchSupervisor {
            generation: 7,
            shutdown: shutdown.clone(),
        };
        assert!(!shutdown.load(Ordering::SeqCst));
        supervisor.stop();
        assert!(shutdown.load(Ordering::SeqCst));
    }
}
