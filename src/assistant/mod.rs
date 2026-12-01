//! Voice assistant: `long_press` → Deepgram STT → DeepSeek → Deepgram TTS.
//!
//! The controlling daemon owns the event loop; everything blocking (Pulse
//! capture, HTTPS, MP3 playback) runs in `spawn_blocking`. A trigger cancels
//! an in-flight answer, mutes A2DP PCM locally, pauses AVRCP music and starts
//! `listening.json` from live RMS. On success or failure the original music
//! state is restored (docs/assistant.md).

pub(crate) mod audio;
pub(crate) mod client;
pub(crate) mod config;
pub(crate) mod datetime;
pub(crate) mod history;
pub(crate) mod intents;
pub(crate) mod wake;
pub(crate) mod wav;
pub(crate) mod weather;

use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::sync::{mpsc, oneshot};
use tokio::task::{JoinError, spawn_blocking};

use crate::anim::model::Animation;
use crate::assistant::intents::AssistantAction;
use crate::bluetooth::AssistantPauseState;
use crate::config::Config;
use crate::daemon::Capsula;
use crate::daemon::actions::SND_LISTENING_START;
use crate::daemon::led_manager::{LedManager, LedOwner};
use crate::error::{CapError, CapResult};
use crate::player::SoundsLaneControl;
use crate::player::commands::{MusicCommand, SoundRequest};
use crate::player::music::{MusicHandle, MusicStatusProbe};

pub use config::{AssistantKeys, load_keys};
pub use history::{History, Message};

/// Short spoken English, no markup or digits.
pub const SYSTEM_PROMPT: &str = "You are a voice assistant on a smart speaker. Reply in English, briefly, naturally, and as if speaking. Write numbers, dates, and units as words, without digits. Do not use markup, lists, tables, emoji, or quotation marks. Do not add explanations about yourself. If you do not know the answer, say so in one sentence.";

/// Guard against an accidentally pasted book becoming every LLM request.
const MAX_SYSTEM_PROMPT_BYTES: usize = 8192;

/// Read the editable system prompt. The file is re-read for every turn, so an
/// operator can change it on the device without rebuilding or restarting
/// `capsulad`. Missing, empty, invalid or oversized files fall back to the
/// built-in prompt; the prompt text itself is never logged.
pub fn load_system_prompt(cfg: &Config) -> String {
    let path = cfg.assistant_prompt_file();
    match std::fs::read(&path) {
        Ok(bytes) if bytes.len() > MAX_SYSTEM_PROMPT_BYTES => {
            tracing::warn!(
                file = %path.display(),
                bytes = bytes.len(),
                limit = MAX_SYSTEM_PROMPT_BYTES,
                "assistant prompt file too large; using built-in prompt"
            );
            SYSTEM_PROMPT.to_string()
        }
        Ok(bytes) => match String::from_utf8(bytes) {
            Ok(text) => {
                let trimmed = text.trim();
                if trimmed.is_empty() {
                    tracing::debug!(
                        file = %path.display(),
                        "assistant prompt file empty; using built-in prompt"
                    );
                    SYSTEM_PROMPT.to_string()
                } else {
                    tracing::debug!(
                        file = %path.display(),
                        bytes = trimmed.len(),
                        "assistant system prompt loaded"
                    );
                    trimmed.to_string()
                }
            }
            Err(e) => {
                tracing::warn!(
                    error = %e,
                    file = %path.display(),
                    "assistant prompt file is not UTF-8; using built-in prompt"
                );
                SYSTEM_PROMPT.to_string()
            }
        },
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            tracing::debug!(
                file = %path.display(),
                "assistant prompt file missing; using built-in prompt"
            );
            SYSTEM_PROMPT.to_string()
        }
        Err(e) => {
            tracing::warn!(
                error = %e,
                file = %path.display(),
                "assistant prompt file unreadable; using built-in prompt"
            );
            SYSTEM_PROMPT.to_string()
        }
    }
}

/// `listening_start.json` starts dark and becomes visible around 80 ms. Let it
/// play a few frames before the RMS-driven `listening.json` preempts it,
/// otherwise a long_press looks like nothing happened. Capture already runs in
/// parallel, so no speech is lost.
const LED_ACK_DELAY_MS: u64 = 180;

#[derive(Clone)]
pub struct AssistantContext {
    pub cfg: Arc<Config>,
    pub keys: Arc<AssistantKeys>,
    pub led_manager: Arc<LedManager>,
    /// Stock trigger acknowledgement, reused when follow-up re-arms.
    pub ack_anim: Option<Arc<Animation>>,
    /// RMS-driven `listening.json` (capture and answer playback).
    pub listening_anim: Option<Arc<Animation>>,
    /// Looped `thinking_loop.json` while NIM forms the answer.
    pub thinking_anim: Option<Arc<Animation>>,
    pub error_anim: Option<Arc<Animation>>,
    /// 0..1000 RMS shared with the LED driver.
    pub level: Arc<AtomicU32>,
    /// Local mute of the A2DP PCM worker.
    pub duck: Arc<AtomicBool>,
    /// Full clear semantics (stop in-flight sound, drop queued sounds too).
    pub sounds: Option<SoundsLaneControl>,
    pub bt_cmds: Option<crate::bluetooth::BtHandle>,
    pub music_tx: Option<MusicHandle>,
    /// Read-only view of the local music worker, used to remember whether a
    /// track was playing before the trigger.
    pub music_status: Option<MusicStatusProbe>,
    /// Device commands are executed by the orchestrator and acknowledged
    /// before the spoken answer starts.
    pub actions_tx: Option<mpsc::Sender<(AssistantAction, oneshot::Sender<()>)>>,
    /// Set when the user explicitly changed playback: cleanup must not undo it.
    pub playback_override: Arc<AtomicBool>,
    /// Home weather forecast, refreshed in the background.
    pub weather: weather::WeatherCache,
    pub history: Arc<Mutex<History>>,
    /// Baseline "was music playing" for a chain of superseded turns. It is
    /// written once by the first trigger and cleared only after a turn
    /// finishes normally, so a second long_press cannot lose the restore
    /// decision just because the first turn already paused AVRCP.
    pub restore_play: Arc<Mutex<Option<bool>>>,
    /// Same baseline for the local music queue (Pause → Play), kept across
    /// superseded turns so a second long_press cannot lose it.
    pub local_restore_play: Arc<Mutex<Option<bool>>>,
}

impl AssistantContext {
    /// Build assistant context from `Capsula` stack handles. no custom IPC;
    /// no `Extension`. Assistant-specific pieces remain explicit.
    #[allow(clippy::too_many_arguments)]
    pub fn from_capsula(
        capsula: &Capsula<'_>,
        cfg: Arc<Config>,
        keys: Arc<AssistantKeys>,
        ack_anim: Option<Arc<Animation>>,
        listening_anim: Option<Arc<Animation>>,
        thinking_anim: Option<Arc<Animation>>,
        error_anim: Option<Arc<Animation>>,
        level: Arc<AtomicU32>,
        duck: Arc<AtomicBool>,
        actions_tx: Option<mpsc::Sender<(AssistantAction, oneshot::Sender<()>)>>,
        playback_override: Arc<AtomicBool>,
        weather: weather::WeatherCache,
        history: Arc<Mutex<History>>,
        restore_play: Arc<Mutex<Option<bool>>>,
        local_restore_play: Arc<Mutex<Option<bool>>>,
    ) -> AssistantContext {
        AssistantContext {
            cfg,
            keys,
            led_manager: capsula.led_manager.clone(),
            ack_anim,
            listening_anim,
            thinking_anim,
            error_anim,
            level,
            duck,
            sounds: capsula.sounds.clone(),
            bt_cmds: capsula.bt.clone(),
            music_tx: capsula.music.clone(),
            music_status: capsula.music.as_ref().map(|m| m.probe()),
            actions_tx,
            playback_override,
            weather,
            history,
            restore_play,
            local_restore_play,
        }
    }

    async fn pause_music(&self) -> AssistantPauseState {
        let fallback = AssistantPauseState {
            delivered: false,
            was_playing: None,
        };
        let Some(bt) = &self.bt_cmds else {
            return fallback;
        };
        let (tx, rx) = oneshot::channel();
        if bt.assistant_pause(tx).await.is_err() {
            return fallback;
        }
        match tokio::time::timeout(Duration::from_millis(1200), rx).await {
            Ok(Ok(state)) => state,
            _ => {
                tracing::warn!("assistant AVRCP pause probe timed out");
                fallback
            }
        }
    }

    async fn resume_music(&self, was_playing: bool) {
        if !was_playing {
            return;
        }
        if let Some(bt) = &self.bt_cmds {
            let _ = tokio::time::timeout(
                Duration::from_millis(1200),
                bt.assistant_resume(was_playing),
            )
            .await;
        }
    }

    /// `Pause` keeps the decoder/queue position; `Stop` would reset it and
    /// leave nothing to restore after the answer.
    fn pause_music_lane(&self) {
        if let Some(tx) = &self.music_tx {
            tx.send(MusicCommand::Pause);
        }
    }

    fn resume_music_lane(&self, was_playing: bool) {
        if !was_playing {
            return;
        }
        if let Some(tx) = &self.music_tx {
            tx.send(MusicCommand::Play);
            tracing::info!("assistant local music restored");
        }
    }

    /// Stop the current UI sound and drop the old FIFO before TTS.
    fn clear_sounds(&self) {
        if let Some(sounds) = &self.sounds {
            sounds.clear();
        }
    }

    /// Reuse the stock trigger acknowledgement when the user may continue the
    /// conversation without another `long_press`. The follow-up gap already
    /// let SoundsLane consume the Clear marker from TTS.
    fn show_listening_ack(&self) {
        if let Some(anim) = &self.ack_anim {
            self.led_manager
                .run_animation(LedOwner::Assistant, anim.clone(), false, None);
        } else {
            tracing::warn!("assistant acknowledgement animation missing; LED stays dark");
        }
        if let Some(sounds) = &self.sounds {
            sounds.play(SoundRequest::new(SND_LISTENING_START));
        }
        tracing::info!("assistant follow-up acknowledgement played");
    }

    /// Loop the stock thinking indicator while the LLM works. Calling another
    /// Assistant LED run (answer/error) cancels this one through ownership.
    fn show_thinking(&self) {
        if let Some(anim) = &self.thinking_anim {
            self.led_manager
                .run_animation(LedOwner::Assistant, anim.clone(), true, None);
            tracing::info!("assistant thinking LED started");
        } else {
            tracing::warn!("assistant thinking animation missing; LED keeps previous frame");
        }
    }

    /// Hand the LEDs back to the RMS-driven listening animation. Used for
    /// capture (trigger/follow-up) and for answer playback.
    fn show_listening(&self, phase: &str) {
        if let Some(anim) = &self.listening_anim {
            self.led_manager
                .run_dynamic(LedOwner::Assistant, anim.clone(), self.level.clone());
            tracing::info!(phase = phase, "assistant RMS listening LED started");
        } else {
            tracing::warn!(
                phase = phase,
                "assistant listening animation missing; LED stays dark"
            );
        }
    }

    fn show_error(&self) {
        if let Some(anim) = &self.error_anim {
            self.led_manager
                .run_animation(LedOwner::Assistant, anim.clone(), false, None);
        }
    }
}

fn blocking_error(e: JoinError) -> CapError {
    CapError::other(format!("assistant worker failed: {e}"))
}

/// Flatten `spawn_blocking(...)` followed by a fallible blocking operation.
fn blocking_result<T>(result: Result<CapResult<T>, JoinError>) -> CapResult<T> {
    result.map_err(blocking_error)?
}

async fn transcribe(
    client: &client::AssistantClient,
    wav: Vec<u8>,
    rate: u32,
) -> CapResult<client::Transcription> {
    let worker = client.clone();
    spawn_blocking(move || worker.transcribe(&wav, rate))
        .await
        .map_err(blocking_error)?
}

/// Resume only music that was playing before the trigger. A delivered Pause
/// counts as "was playing" only when the target exposes no Status property
/// (legacy MediaControl1). No AVRCP target at all means there is nothing to
/// resume.
fn should_resume(state: AssistantPauseState) -> bool {
    match state.was_playing {
        Some(playing) => playing,
        None => state.delivered,
    }
}

/// How a capture-and-answer cycle finished. Cancellation is an `Err` so the
/// caller can still restore audio state in `run`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TurnEnd {
    /// Weather facts, device commands and social closers end the session: the
    /// assistant LED is released and follow-up does not re-arm. Ordinary
    /// answers keep it.
    Answered {
        ends_session: bool,
    },
    NoSpeech,
}

/// One assistant session. It starts with the `long_press` turn and, while
/// follow-up is enabled, immediately re-arms the microphone after each spoken
/// answer. Silence ends the session gracefully. Audio state is always
/// restored, even on failure or cancellation.
pub async fn run(ctx: AssistantContext, cancel: Arc<AtomicBool>) -> CapResult<()> {
    ctx.duck.store(true, Ordering::SeqCst);
    let pause = ctx.pause_music().await;
    // With no Status property (legacy MediaControl1) we trust a delivered
    // Pause. When AVRCP was unavailable there is nothing to resume. Keep the
    // decision across superseded turns: a second trigger sees "paused" only
    // because this turn already paused it.
    let restore_play = {
        let mut baseline = ctx.restore_play.lock().unwrap_or_else(|e| e.into_inner());
        *baseline.get_or_insert(should_resume(pause))
    };
    // Only a lane that was feeding PCM before the trigger may be resumed.
    // A missing probe (lane unavailable) means there is nothing local to
    // restore. `playing()` is answered between playback chunks as well, so
    // this stays correct while a track is active.
    let local_playing = ctx.music_status.as_ref().is_some_and(|p| p.playing());
    let restore_local_play = {
        let mut baseline = ctx
            .local_restore_play
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        *baseline.get_or_insert(local_playing)
    };
    ctx.pause_music_lane();

    let mut turn = 0u32;
    let mut result: CapResult<()> = Ok(());
    loop {
        let followup = turn > 0;
        match conversation(&ctx, &cancel, followup).await {
            Ok(TurnEnd::Answered { ends_session }) => {
                if ends_session {
                    tracing::info!("assistant ended the session without follow-up");
                    break;
                }
            }
            Ok(TurnEnd::NoSpeech) => {
                if followup {
                    tracing::info!("assistant follow-up ended on silence");
                } else {
                    result = Err(CapError::Other("no speech detected".into()));
                }
                break;
            }
            Err(e) => {
                result = Err(e);
                break;
            }
        }
        if !ctx.cfg.assistant_followup || cancel.load(Ordering::SeqCst) {
            break;
        }
        ctx.level.store(0, Ordering::SeqCst);
        tokio::time::sleep(Duration::from_millis(ctx.cfg.assistant_followup_gap_ms)).await;
        if cancel.load(Ordering::SeqCst) {
            result = Err(CapError::Other("assistant cancelled".into()));
            break;
        }
        // The user may talk again now: give the same LED and sound ack as a
        // fresh long_press before the follow-up recorder starts.
        ctx.show_listening_ack();
        tracing::info!("assistant follow-up listening re-armed");
        turn += 1;
    }

    // Restore in a fixed order: unhide A2DP PCM, then let the phone play.
    ctx.level.store(0, Ordering::SeqCst);
    ctx.led_manager.clear_owner(LedOwner::Assistant);
    ctx.duck.store(false, Ordering::SeqCst);
    // An explicit play/pause/track command from the user wins: do not restore
    // the state captured when the assistant was triggered.
    if !ctx.playback_override.load(Ordering::SeqCst) {
        ctx.resume_music(restore_play).await;
        ctx.resume_music_lane(restore_local_play);
    }
    ctx.playback_override.store(false, Ordering::SeqCst);
    *ctx.restore_play.lock().unwrap_or_else(|e| e.into_inner()) = None;
    *ctx.local_restore_play
        .lock()
        .unwrap_or_else(|e| e.into_inner()) = None;

    match &result {
        Ok(()) => {}
        Err(e) if cancel.load(Ordering::SeqCst) => {
            tracing::debug!(error = %e, "assistant turn superseded by a new trigger");
        }
        Err(e) => {
            tracing::warn!(error = %e, "assistant turn failed");
            ctx.show_error();
        }
    }
    result
}

async fn conversation(
    ctx: &AssistantContext,
    cancel: &Arc<AtomicBool>,
    followup: bool,
) -> CapResult<TurnEnd> {
    let cfg = ctx.cfg.clone();
    let level = ctx.level.clone();
    let capture_cancel = cancel.clone();
    let capturing = spawn_blocking(move || audio::capture(&cfg, &level, &capture_cancel));

    // Both a fresh trigger and a follow-up re-arm play the stock
    // `listening_start` acknowledgement first. Keep it visible briefly before
    // the RMS animation takes over; capture already runs in parallel, so no
    // words are lost during the hand-off.
    tokio::time::sleep(Duration::from_millis(LED_ACK_DELAY_MS)).await;
    if !cancel.load(Ordering::SeqCst) {
        ctx.show_listening(if followup { "follow-up" } else { "trigger" });
    }

    let captured = capturing.await.map_err(blocking_error)??;
    let mut samples = match captured {
        audio::CaptureOutcome::Captured(samples) => samples,
        audio::CaptureOutcome::NoSpeech => {
            // Silence after an answer is a normal end of the follow-up window,
            // not an error deserving listening_error animation.
            return if followup {
                Ok(TurnEnd::NoSpeech)
            } else {
                Err(CapError::Other("no speech detected".into()))
            };
        }
        audio::CaptureOutcome::Cancelled => {
            return Err(CapError::Other("assistant cancelled".into()));
        }
    };
    let peak = samples
        .iter()
        .map(|s| s.unsigned_abs() as u32)
        .max()
        .unwrap_or(0);
    tracing::info!(
        samples = samples.len(),
        duration_ms = samples.len() as u64 * 1000 / 16_000,
        rms = audio::rms(&samples),
        peak,
        "assistant capture summary"
    );
    // A capture taken before the mic keeper has fully warmed the ALSA source
    // can be 4-5x quieter than normal. Lift only quiet material; already-hot
    // speech (including the successful ~28k peak case) is left untouched.
    let gain = if peak > 0 && peak < 12_000 {
        (24_000.0 / peak as f64).clamp(1.0, 4.0)
    } else {
        1.0
    };
    if gain > 1.05 {
        for sample in &mut samples {
            let lifted = (*sample as f64 * gain).round();
            *sample = lifted.clamp(i16::MIN as f64, i16::MAX as f64) as i16;
        }
        tracing::info!(gain, "assistant capture gain applied");
    }
    ensure_active(cancel)?;

    // Silent ring while the network works.
    ctx.level.store(0, Ordering::SeqCst);
    let client = client::AssistantClient::new(ctx.cfg.clone(), ctx.keys.clone());

    let wav = wav::encode_wav(&samples, 16_000);
    let transcription = transcribe(&client, wav, 16_000).await?;
    // Log even an empty transcript: it is the only way to tell "Deepgram
    // returned no text" apart from a capture that never opened VAD.
    tracing::info!(
        request_id = transcription.request_id.as_deref().unwrap_or(""),
        transcript = %transcription.text,
        annotated = %transcription.annotated,
        "assistant STT result"
    );
    if transcription.text.is_empty() {
        return Err(CapError::Other("empty transcript".into()));
    }
    ensure_active(cancel)?;

    // From here until the answer text exists, show the stock looped thinking
    // indicator instead of a silent/dark mic animation.
    ctx.show_thinking();

    let base_prompt = load_system_prompt(&ctx.cfg);
    let mut system_prompt = base_prompt.clone();
    system_prompt.push_str("\n\n");
    system_prompt.push_str(intents::INTENT_PROMPT);
    system_prompt.push_str("\n\nContext:\n");
    system_prompt.push_str(&datetime::local_context_line());
    if let Some(line) = ctx
        .weather
        .snapshot()
        .map(|s| s.context_line())
        .filter(|s| !s.is_empty())
    {
        system_prompt.push('\n');
        system_prompt.push_str(&line);
    }
    let messages = {
        let mut history = ctx.history.lock().unwrap_or_else(|e| e.into_inner());
        history.maybe_reset();
        history.note_activity();
        // Only the intent call sees confidence markers. History and later
        // reply calls keep the clean transcript so markers cannot be learned
        // as part of the assistant's own wording.
        history.messages_with_current(&system_prompt, &transcription.annotated)
    };
    let client_llm = client.clone();
    let raw_envelope = spawn_blocking(move || client_llm.complete_intent(&messages))
        .await
        .map_err(blocking_error)??;
    ensure_active(cancel)?;

    let envelope = match intents::parse(&raw_envelope) {
        Ok(envelope) => envelope,
        Err(e) => {
            let preview: String = raw_envelope.chars().take(300).collect();
            tracing::warn!(error = %e, preview = %preview, "intent envelope invalid; using model reply");
            // A bad slot must not be read as JSON. Prefer the reply already
            // written by the model in the prompt language; if it is missing,
            // ask for a short spoken error with the same prompt.
            let reply = match intents::reply_from_raw(&raw_envelope) {
                Some(reply) => reply,
                None => {
                    let client_reply = client.clone();
                    let system = base_prompt.clone();
                    let question = transcription.text.clone();
                    blocking_result(
                        spawn_blocking(move || {
                            client_reply.complete_reply(
                                &system,
                                &question,
                                "The request could not be understood.",
                            )
                        })
                        .await,
                    )?
                }
            };
            intents::Envelope {
                intent: intents::Intent::Chat { reply },
                reply: None,
            }
        }
    };
    ensure_active(cancel)?;
    tracing::info!(intent = ?envelope.intent, "assistant intent");

    // Control commands are applied before TTS so the device reacts without
    // waiting for speech synthesis. Weather facts, device commands and social
    // closers end the session: follow-up listening would otherwise keep the
    // assistant LED lit.
    let ends_session = envelope.intent.ends_session();
    execute_action(ctx, cancel, &envelope.intent).await?;

    let reply = match &envelope.intent {
        intents::Intent::Chat { reply } | intents::Intent::Acknowledge { reply } => reply.clone(),
        other => {
            // Cached home weather for today/tomorrow/day-after-tomorrow is
            // already in the prompt context; no second call is needed.
            let home_days = ctx.weather.snapshot().map_or(0, |s| s.days.len());
            let home_weather_in_context = matches!(
                other,
                intents::Intent::GetWeather {
                    location: None,
                    days_ahead
                } if usize::from(*days_ahead) < home_days
            );
            let needs_fact = match other {
                intents::Intent::GetWeather { location: None, .. } => {
                    !home_weather_in_context || envelope.reply.is_none()
                }
                _ => other.needs_tool_result() || envelope.reply.is_none(),
            };
            if needs_fact {
                // Tool failures become a spoken error in the prompt language,
                // not an error animation with no answer.
                let result: CapResult<String> = match other {
                    intents::Intent::GetWeather {
                        location,
                        days_ahead,
                    } => {
                        let days = usize::from(*days_ahead);
                        if let Some(name) = location {
                            let cfg = ctx.cfg.clone();
                            let name = name.clone();
                            blocking_result(
                                spawn_blocking(move || weather::named_fact(&cfg, &name, days))
                                    .await,
                            )
                        } else {
                            let snapshot = match ctx.weather.snapshot() {
                                Some(snapshot) => Some(snapshot),
                                None => {
                                    let cfg = ctx.cfg.clone();
                                    let cache = ctx.weather.clone();
                                    blocking_result(
                                        spawn_blocking(move || cache.refresh_now(&cfg)).await,
                                    )
                                    .ok()
                                }
                            };
                            snapshot
                                .ok_or_else(|| CapError::Other("home weather unavailable".into()))?
                                .fact_line(days)
                        }
                    }
                    intents::Intent::GetCurrentTime { timezone } => match timezone {
                        Some(timezone) => datetime::zoned_fact(timezone, false),
                        None => Ok(datetime::local_fact(false)),
                    },
                    intents::Intent::GetCurrentDate { timezone } => match timezone {
                        Some(timezone) => datetime::zoned_fact(timezone, true),
                        None => Ok(datetime::local_fact(true)),
                    },
                    _ => Ok("The requested action was completed.".to_string()),
                };
                let fact = match result {
                    Ok(fact) => fact,
                    Err(e) => {
                        tracing::warn!(error = %e, "assistant tool failed");
                        "The tool could not provide the requested information.".to_string()
                    }
                };
                tracing::info!(fact = %fact, "assistant tool result");
                let client_reply = client.clone();
                let system = base_prompt.clone();
                let question = transcription.text.clone();
                blocking_result(
                    spawn_blocking(move || client_reply.complete_reply(&system, &question, &fact))
                        .await,
                )?
            } else {
                envelope.reply.clone().unwrap_or_default()
            }
        }
    };
    let reply = reply.trim().to_string();
    if reply.is_empty() {
        return Err(CapError::Other("empty LLM answer".into()));
    }
    {
        let mut history = ctx.history.lock().unwrap_or_else(|e| e.into_inner());
        history.add_exchange(&transcription.text, &reply);
    }
    ensure_active(cancel)?;

    answer_turn(ctx, cancel, &client, &reply).await?;
    Ok(TurnEnd::Answered { ends_session })
}

/// Apply any device action before TTS so the device reacts without waiting for
/// speech synthesis; `ends_session` is decided by the intent itself.
async fn execute_action(
    ctx: &AssistantContext,
    cancel: &AtomicBool,
    intent: &intents::Intent,
) -> CapResult<()> {
    if let Some(action) = intent.action()
        && let Some(tx) = &ctx.actions_tx
    {
        let (ack_tx, ack_rx) = oneshot::channel();
        if tx.send((action, ack_tx)).await.is_err() || ack_rx.await.is_err() {
            return Err(CapError::Other("assistant action channel closed".into()));
        }
        tracing::info!(?action, "assistant device action applied");
    }
    ensure_active(cancel)
}

/// Speak a non-empty answer and drive `listening.json` from the TTS PCM.
async fn answer_turn(
    ctx: &AssistantContext,
    cancel: &Arc<AtomicBool>,
    client: &client::AssistantClient,
    reply: &str,
) -> CapResult<()> {
    // Answer text exists: stop the thinking loop and drive `listening.json`
    // from the TTS PCM for the rest of the spoken reply.
    ctx.show_listening("answer");

    // The answer owns the speaker: drop every queued UI sound first.
    ctx.clear_sounds();
    ctx.level.store(0, Ordering::SeqCst);
    let client_tts = client.clone();
    let reply = reply.to_string();
    let mp3 = spawn_blocking(move || client_tts.synthesize(&reply))
        .await
        .map_err(blocking_error)??;
    ensure_active(cancel)?;

    let cfg = ctx.cfg.clone();
    let level = ctx.level.clone();
    let tts_cancel = cancel.clone();
    spawn_blocking(move || audio::play_answer(&cfg, mp3, &level, &tts_cancel))
        .await
        .map_err(blocking_error)??;
    Ok(())
}

fn ensure_active(cancel: &AtomicBool) -> CapResult<()> {
    if cancel.load(Ordering::SeqCst) {
        Err(CapError::Other("assistant cancelled".into()))
    } else {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::player::music::MusicStatus;
    use std::path::PathBuf;

    fn cfg_with_prompt(path: PathBuf) -> Config {
        Config {
            assistant_prompt_file: path,
            ..Config::default()
        }
    }

    #[test]
    fn resumes_only_music_that_was_playing() {
        assert!(should_resume(AssistantPauseState {
            delivered: true,
            was_playing: Some(true),
        }));
        assert!(!should_resume(AssistantPauseState {
            delivered: true,
            was_playing: Some(false),
        }));
        // Legacy target: no Status, but Pause reached it.
        assert!(should_resume(AssistantPauseState {
            delivered: true,
            was_playing: None,
        }));
        // No AVRCP target: there is nothing on the BT lane to resume.
        assert!(!should_resume(AssistantPauseState {
            delivered: false,
            was_playing: None,
        }));
    }

    #[test]
    fn resumes_only_local_music_that_was_playing() {
        assert!(
            MusicStatus {
                playing: true,
                paused: false,
            }
            .is_playing()
        );
        assert!(
            !MusicStatus {
                playing: true,
                paused: true,
            }
            .is_playing()
        );
        assert!(!MusicStatus::default().is_playing());
    }

    #[test]
    fn system_prompt_forbids_digits_in_english() {
        assert!(SYSTEM_PROMPT.contains("without digits"));
        assert!(SYSTEM_PROMPT.contains("in English"));
    }

    #[test]
    fn load_system_prompt_rereads_edited_file() {
        let dir = std::env::temp_dir().join(format!("capsula-prompt-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("prompt.txt");
        let cfg = cfg_with_prompt(path.clone());

        std::fs::write(&path, "  First prompt\n").unwrap();
        assert_eq!(load_system_prompt(&cfg), "First prompt");
        // Editing the file must take effect on the next turn without restart.
        std::fs::write(&path, "Second prompt\n").unwrap();
        assert_eq!(load_system_prompt(&cfg), "Second prompt");

        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn load_system_prompt_falls_back_for_bad_files() {
        let dir =
            std::env::temp_dir().join(format!("capsula-prompt-fallback-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let missing = cfg_with_prompt(dir.join("missing.txt"));
        assert_eq!(load_system_prompt(&missing), SYSTEM_PROMPT);

        let path = dir.join("prompt.txt");
        let cfg = cfg_with_prompt(path.clone());
        std::fs::write(&path, " \n\t").unwrap();
        assert_eq!(load_system_prompt(&cfg), SYSTEM_PROMPT);

        std::fs::write(&path, [0xff, 0xfe]).unwrap();
        assert_eq!(load_system_prompt(&cfg), SYSTEM_PROMPT);

        std::fs::write(&path, vec![b'x'; MAX_SYSTEM_PROMPT_BYTES + 1]).unwrap();
        assert_eq!(load_system_prompt(&cfg), SYSTEM_PROMPT);

        std::fs::remove_dir_all(&dir).ok();
    }
}
