//! Compact intent envelope for the assistant.
//!
//! The model gets a short English-only list of intents instead of full
//! provider tool schemas. It returns one JSON object with the selected intent,
//! its slots and a short spoken reply. Parsing is strict: an unparseable
//! envelope is handled by the caller as an ordinary chat answer.

use serde_json::Value;

use crate::error::{CapError, CapResult};
use crate::player::RadioChannel;

/// Open-Meteo's hard limit for `forecast_days`.
pub const MAX_FORECAST_DAYS: u8 = 16;

/// Appended to the editable system prompt. Contains no language instruction:
/// the reply language is owned by `assistant_prompt.txt` alone.
pub const INTENT_PROMPT: &str = "\
Available intents. Reply with JSON only: {\"intent\":\"name\",\"slots\":{...},\"reply\":\"one short spoken sentence\"}.
Words shown as [word(0.42)] in the request are low-confidence ASR guesses; the number is a confidence score, not part of the request.
get_weather: Get the weather for a day. Slots: location (optional city name), days_ahead (optional integer 0..16; zero today, one tomorrow, two the day after tomorrow). If no location is given, use the configured home location. If no day is given, use today. Forecasts are available up to sixteen days ahead.
get_current_time: Get the current time. Slot: timezone (optional IANA name such as America/New_York). If no time zone is given, use the device local time.
get_current_date: Get today's date and weekday. Slot: timezone (optional IANA name). If no time zone is given, use the device local date.
set_volume: Set the speaker volume. Slot: level, an integer from 0 to 100.
adjust_volume: Change the volume relative to its current level. Slot: delta, an integer from -100 to 100.
mute: Mute the speaker and remember the previous level. No slots.
unmute: Restore the level saved by mute. No slots.
play: Start or resume playback. No slots.
pause: Pause playback. No slots.
next_track: Skip to the next track. No slots.
previous_track: Go back to the previous track. No slots.
play_radio: Start internet radio. Slot: channel, one of mix1, mix2, dreams, venice. Use mix1 when no channel is named. Map \"mix two\", \"two\", \"2\", \"два\", \"микс два\" to mix2. Map \"for sleep\", \"для сну\", \"для сна\", \"dreams\" to dreams. Map \"venice\", \"Венеція\", \"Venice Classic Radio\", \"італійська класика\", \"класична музика Венеція\", \"Italy classical\" to venice. Treat \"включи радио джаз\", \"включи радио джаз два\", \"радио джаз микс два\", \"включи радио джаз для сну\", \"включи класичну музику Венеція\", \"радіо Венеція\", \"італійська класика\" as this intent.
chat: Answer any other request. No slots; put the complete spoken answer in reply.
acknowledge: Acknowledge a short social phrase such as thanks, praise, confirmation, farewell or an explicit stop. No slots; put the complete spoken answer in reply. Ends the session: do not ask another question, offer further help, or invite a follow-up.
Rules: reply must be one short spoken sentence in the language of the main system prompt. Write numbers, dates and units as words, never digits. Do not use markup or quotation marks. Previous answers in the conversation are spoken text, not examples of this output format. Always return a JSON envelope, including follow-up requests.";

/// A device command that the orchestrator executes on the assistant's behalf.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AssistantAction {
    SetVolume { level: u8 },
    AdjustVolume { delta: i16 },
    Mute,
    Unmute,
    Play,
    Pause,
    NextTrack,
    PreviousTrack,
    PlayRadio { channel: RadioChannel },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Intent {
    GetWeather {
        location: Option<String>,
        days_ahead: u8,
    },
    GetCurrentTime {
        timezone: Option<String>,
    },
    GetCurrentDate {
        timezone: Option<String>,
    },
    SetVolume {
        level: u8,
    },
    AdjustVolume {
        delta: i16,
    },
    Mute,
    Unmute,
    Play,
    Pause,
    NextTrack,
    PreviousTrack,
    PlayRadio {
        channel: RadioChannel,
    },
    Chat {
        reply: String,
    },
    Acknowledge {
        reply: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Envelope {
    pub intent: Intent,
    /// Spoken text from the model. Used only when every fact needed for the
    /// answer was already in the prompt context; otherwise regenerated from
    /// the tool result with a short second call.
    pub reply: Option<String>,
}

impl Intent {
    /// Device commands are executed locally before TTS starts.
    pub fn action(&self) -> Option<AssistantAction> {
        match self {
            Intent::SetVolume { level } => Some(AssistantAction::SetVolume { level: *level }),
            Intent::AdjustVolume { delta } => Some(AssistantAction::AdjustVolume { delta: *delta }),
            Intent::Mute => Some(AssistantAction::Mute),
            Intent::Unmute => Some(AssistantAction::Unmute),
            Intent::Play => Some(AssistantAction::Play),
            Intent::Pause => Some(AssistantAction::Pause),
            Intent::NextTrack => Some(AssistantAction::NextTrack),
            Intent::PreviousTrack => Some(AssistantAction::PreviousTrack),
            Intent::PlayRadio { channel } => Some(AssistantAction::PlayRadio { channel: *channel }),
            _ => None,
        }
    }

    /// True when the turn must close the session instead of re-arming
    /// follow-up listening: weather facts, device commands and social closers.
    pub fn ends_session(&self) -> bool {
        matches!(self, Intent::GetWeather { .. } | Intent::Acknowledge { .. })
            || self.action().is_some()
    }

    /// True for intents that need a tool result after the first model call.
    pub fn needs_tool_result(&self) -> bool {
        match self {
            Intent::GetWeather {
                location,
                days_ahead,
            } => location.is_some() || *days_ahead > 2,
            Intent::GetCurrentTime { timezone } | Intent::GetCurrentDate { timezone } => {
                timezone.is_some()
            }
            _ => false,
        }
    }
}

/// Strip an optional Markdown code fence so a model that wraps its JSON in
/// ```json ... ``` is still parsed strictly.
fn json_candidate(text: &str) -> &str {
    let trimmed = text.trim();
    match (trimmed.find('{'), trimmed.rfind('}')) {
        (Some(start), Some(end)) if end > start => &trimmed[start..=end],
        _ => trimmed,
    }
}

fn optional_string(slots: &Value, key: &str) -> Option<String> {
    slots
        .get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

fn required_i64(slots: &Value, key: &str) -> CapResult<i64> {
    slots
        .get(key)
        .and_then(Value::as_i64)
        .ok_or_else(|| CapError::Other(format!("intent slot '{key}' must be an integer")))
}

fn optional_u8(slots: &Value, key: &str, default: u8, max: u8) -> CapResult<u8> {
    let Some(value) = slots.get(key) else {
        return Ok(default);
    };
    if value.is_null() {
        return Ok(default);
    }
    let number = value
        .as_i64()
        .ok_or_else(|| CapError::Other(format!("intent slot '{key}' must be an integer")))?;
    if !(0..=i64::from(max)).contains(&number) {
        return Err(CapError::Other(format!(
            "intent slot '{key}' out of 0..{max}"
        )));
    }
    Ok(number as u8)
}

/// Read the spoken text from a response that failed strict parsing. This lets
/// a valid sentence in a slightly malformed envelope survive without being
/// spoken as JSON, while keeping the language owned by the main prompt.
pub fn reply_from_raw(text: &str) -> Option<String> {
    let value: Value = serde_json::from_str(json_candidate(text)).ok()?;
    value
        .get("reply")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

/// Parse one model response into an intent envelope.
pub fn parse(text: &str) -> CapResult<Envelope> {
    let value: Value = serde_json::from_str(json_candidate(text))
        .map_err(|e| CapError::Other(format!("intent envelope is not JSON: {e}")))?;
    let name = value
        .get("intent")
        .and_then(Value::as_str)
        .ok_or_else(|| CapError::Other("intent envelope has no intent name".into()))?;
    let slots = value
        .get("slots")
        .cloned()
        .unwrap_or_else(|| Value::Object(Default::default()));
    if !slots.is_object() {
        return Err(CapError::Other("intent slots must be an object".into()));
    }
    let reply = reply_from_raw(text);

    let intent = match name.trim() {
        "get_weather" => Intent::GetWeather {
            location: optional_string(&slots, "location"),
            days_ahead: optional_u8(&slots, "days_ahead", 0, MAX_FORECAST_DAYS)?,
        },
        "get_current_time" => Intent::GetCurrentTime {
            timezone: optional_string(&slots, "timezone"),
        },
        "get_current_date" => Intent::GetCurrentDate {
            timezone: optional_string(&slots, "timezone"),
        },
        "set_volume" => {
            let level = required_i64(&slots, "level")?;
            if !(0..=100).contains(&level) {
                return Err(CapError::Other("intent slot 'level' out of 0..100".into()));
            }
            Intent::SetVolume { level: level as u8 }
        }
        "adjust_volume" => {
            let delta = required_i64(&slots, "delta")?;
            if !(-100..=100).contains(&delta) {
                return Err(CapError::Other(
                    "intent slot 'delta' out of -100..100".into(),
                ));
            }
            Intent::AdjustVolume {
                delta: delta as i16,
            }
        }
        "mute" => Intent::Mute,
        "unmute" => Intent::Unmute,
        "play" => Intent::Play,
        "pause" => Intent::Pause,
        "next_track" => Intent::NextTrack,
        "previous_track" => Intent::PreviousTrack,
        "play_radio" => {
            let channel = match optional_string(&slots, "channel") {
                None => RadioChannel::Mix1,
                Some(raw) => RadioChannel::parse(&raw).ok_or_else(|| {
                    CapError::Other(format!("intent slot 'channel' has no radio channel: {raw}"))
                })?,
            };
            Intent::PlayRadio { channel }
        }
        "chat" => Intent::Chat {
            reply: reply
                .clone()
                .ok_or_else(|| CapError::Other("chat intent has no reply".into()))?,
        },
        "acknowledge" => Intent::Acknowledge {
            reply: reply
                .clone()
                .ok_or_else(|| CapError::Other("acknowledge intent has no reply".into()))?,
        },
        other => return Err(CapError::Other(format!("unknown intent '{other}'"))),
    };

    Ok(Envelope { intent, reply })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_weather_defaults_and_tomorrow() {
        let envelope =
            parse(r#"{"intent":"get_weather","slots":{},"reply":"It is raining."}"#).unwrap();
        assert_eq!(
            envelope.intent,
            Intent::GetWeather {
                location: None,
                days_ahead: 0
            }
        );
        assert!(!envelope.intent.needs_tool_result());

        let envelope =
            parse(r#"{"intent":"get_weather","slots":{"location":"New York","days_ahead":2}}"#)
                .unwrap();
        assert_eq!(
            envelope.intent,
            Intent::GetWeather {
                location: Some("New York".into()),
                days_ahead: 2
            }
        );
        assert!(envelope.intent.needs_tool_result());
    }

    #[test]
    fn parses_control_intents_and_actions() {
        let envelope = parse(r#"{"intent":"set_volume","slots":{"level":50}}"#).unwrap();
        assert_eq!(envelope.intent, Intent::SetVolume { level: 50 });
        assert_eq!(
            envelope.intent.action(),
            Some(AssistantAction::SetVolume { level: 50 })
        );

        let envelope = parse(r#"{"intent":"adjust_volume","slots":{"delta":-10}}"#).unwrap();
        assert_eq!(envelope.intent, Intent::AdjustVolume { delta: -10 });
        assert_eq!(
            envelope.intent.action(),
            Some(AssistantAction::AdjustVolume { delta: -10 })
        );
        assert_eq!(
            parse(r#"{"intent":"previous_track","slots":{}}"#)
                .unwrap()
                .intent
                .action(),
            Some(AssistantAction::PreviousTrack)
        );
    }

    #[test]
    fn parses_radio_channels_and_spoken_aliases() {
        let envelope =
            parse(r#"{"intent":"play_radio","slots":{},"reply":"Вмикаю джаз."}"#).unwrap();
        assert_eq!(
            envelope.intent,
            Intent::PlayRadio {
                channel: RadioChannel::Mix1
            }
        );
        assert_eq!(
            envelope.intent.action(),
            Some(AssistantAction::PlayRadio {
                channel: RadioChannel::Mix1
            })
        );
        assert!(envelope.intent.ends_session());

        for (slot, expected) in [
            ("mix2", RadioChannel::Mix2),
            ("2", RadioChannel::Mix2),
            ("два", RadioChannel::Mix2),
            ("микс два", RadioChannel::Mix2),
            ("dreams", RadioChannel::Dreams),
            ("для сну", RadioChannel::Dreams),
            ("for sleep", RadioChannel::Dreams),
            ("мікс 1", RadioChannel::Mix1),
            ("venice", RadioChannel::Venice),
            ("венеція", RadioChannel::Venice),
            ("класична музика Венеція", RadioChannel::Venice),
            ("італійська класика", RadioChannel::Venice),
        ] {
            let text = format!(
                "{{\"intent\":\"play_radio\",\"slots\":{{\"channel\":\"{slot}\"}},\"reply\":\"Ok.\"}}"
            );
            assert_eq!(
                parse(&text).unwrap().intent,
                Intent::PlayRadio { channel: expected },
                "slot: {slot}"
            );
        }

        assert!(parse(r#"{"intent":"play_radio","slots":{"channel":"gems"}}"#).is_err());
    }

    #[test]
    fn parses_code_fenced_json_and_chat() {
        let text = "```json\n{\"intent\":\"chat\",\"slots\":{},\"reply\":\"Hello there.\"}\n```";
        assert_eq!(
            parse(text).unwrap().intent,
            Intent::Chat {
                reply: "Hello there.".into()
            }
        );
    }

    #[test]
    fn weather_acknowledge_and_commands_end_the_session() {
        let weather =
            parse(r#"{"intent":"get_weather","slots":{},"reply":"It is raining."}"#).unwrap();
        assert!(weather.intent.ends_session());
        assert!(weather.intent.action().is_none());

        let ack =
            parse(r#"{"intent":"acknowledge","slots":{},"reply":"You are welcome."}"#).unwrap();
        assert_eq!(
            ack.intent,
            Intent::Acknowledge {
                reply: "You are welcome.".into()
            }
        );
        assert!(ack.intent.ends_session());
        assert!(ack.intent.action().is_none());

        let chat = parse(r#"{"intent":"chat","slots":{},"reply":"Hello."}"#).unwrap();
        assert!(!chat.intent.ends_session());
        let volume = parse(r#"{"intent":"set_volume","slots":{"level":40}}"#).unwrap();
        assert!(volume.intent.ends_session());
    }

    #[test]
    fn rejects_bad_slots_and_missing_reply() {
        assert!(parse(r#"{"intent":"set_volume","slots":{"level":120}}"#).is_err());
        assert!(parse(r#"{"intent":"get_weather","slots":{"days_ahead":17}}"#).is_err());
        assert!(parse(r#"{"intent":"adjust_volume","slots":{"delta":500}}"#).is_err());
        assert!(parse(r#"{"intent":"chat","slots":{}}"#).is_err());
        assert!(parse(r#"{"intent":"acknowledge","slots":{}}"#).is_err());
        assert!(parse("plain prose without json").is_err());
    }

    #[test]
    fn raw_reply_survives_a_bad_slot() {
        let text = r#"{"intent":"get_weather","slots":{"days_ahead":17},"reply":"Sorry, that day is too far away."}"#;
        assert!(parse(text).is_err());
        assert_eq!(
            reply_from_raw(text).as_deref(),
            Some("Sorry, that day is too far away.")
        );
        assert_eq!(reply_from_raw("plain prose"), None);
    }
}
