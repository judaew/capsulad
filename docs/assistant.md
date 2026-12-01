---
revision: capsulad 1.1.0
---

# Voice assistant

The assistant can be activated by the `long_press` gesture or by a local wake
word trigger. Wake word detection runs the local `marusia` model. Model files
are supplied by the operator and are never stored in this repository. Request
processing happens in the cloud. Wake word inference, VAD, and audio playback
run locally.

`AssistantContext::from_capsula` builds assistant context from `Capsula`;
`AssistantAction` and `Orchestrator::handle_assistant_action` remain; no
`Extension`; no custom IPC. `docs/api.md`.

## 1. Pipeline

### 1.1. Activation

After a trigger (`long_press` or wake word) the daemon:

1. Starts the `listening_start` LED animation (`LedOwner::Assistant`);
2. Plays `03_listening_start_touch.flac`;
3. Reads Status via AVRCP (to remember whether music was playing) and always
   sends `Pause` when there is an active target; `Play` after the answer is
   sent only if the state was `playing`;
4. Ducks Bluetooth audio: the A2DP worker keeps writing zero PCM frames into
   the capsula-a2dp-aac stream. This is done independently of AVRCP to
   preserve stream synchronisation;
5. Pauses local playback through MusicLane, remembering whether the queue was
   playing.

The A2DP transport stays connected throughout. Both triggers call the same
`trigger_assistant()` path in the orchestrator, so LED, sound, ducking, STT,
LLM, TTS, and cleanup behave identically.

See section 2.6 in [bluetooth.md](bluetooth.md).

### 1.2. Audio capture

The daemon opens the PulseAudio source `speex` with:

- sample rate 16 kHz;
- one channel (mono);
- AEC and beamforming enabled.

The six physical microphones are processed in PulseAudio: capsulad receives an
already beamformed mono stream and does no mixing of its own. The WAV for STT
declares exactly 16 kHz / 1 channel, as Deepgram expects.

Adaptive VAD detects the boundaries of the voice request. The same continuous
mic keeper stream also feeds the optional wake word detector; VAD is applied
only to the request recorder, never before the detector.

### 1.3. Request recognition

The WAV file is sent to Deepgram STT with:

- model `nova-3`;
- language `en` (default, changed with
  `assistant_stt_language`);
- formatting `smart_format`.

Deepgram also returns per-word `confidence`. Words below `0.65` are marked
in the text sent to the intent call, for example `set volume to [plugs(0.42)]`.
The clean transcript is used for dialogue history and the spoken reply prompt,
so the markers never become part of the assistant's answer. Logs include the
Deepgram `request_id` and the marked text for debugging one recognition.

### 1.4. Response generation

While the LLM prepares the answer, the looping `thinking_loop` LED animation
is shown.

The request text is passed to an OpenAI-compatible LLM endpoint through
`chat/completions`:

- default endpoint DeepSeek, model `deepseek-flash`;
- both values can be changed in the config;
- thinking mode is explicitly disabled for speed.

The first call returns one compact JSON envelope:

```json
{"intent":"get_weather","slots":{"days_ahead":1},"reply":"Tomorrow will be sunny."}
```

The model chooses an intent from a short English-only list, fills its slots and
writes the spoken reply. It does not receive provider tool schemas. Intent
metadata is language-neutral; the reply language is owned only by
`assistant_prompt.txt`. Mapping "tomorrow" to `days_ahead=1` is slot extraction,
not reasoning, so thinking stays disabled.

| Intent             | Slots                         | Action                                      |
|--------------------|-------------------------------|---------------------------------------------|
| `get_weather`      | `location?`, `days_ahead?`    | Read cache or forecast, end the session     |
| `get_current_time` | `timezone?`                   | Read local time or named IANA time zone     |
| `get_current_date` | `timezone?`                   | Read local date or named IANA time zone     |
| `set_volume`       | `level` (0..100)              | Set absolute volume                         |
| `adjust_volume`    | `delta` (-100..100)           | Change volume relative to current level     |
| `mute`             | none                          | Remember level and set volume to zero       |
| `unmute`           | none                          | Restore remembered level                    |
| `play`             | none                          | Start or resume playback                    |
| `pause`            | none                          | Pause playback                              |
| `next_track`       | none                          | Skip forward                                |
| `previous_track`   | none                          | Skip back                                   |
| `play_radio`       | `channel?` (`mix1`/`mix2`/`dreams`/`venice`) | Start internet radio, end the session |
| `chat`             | none                          | Put the complete answer in `reply`, keep follow-up |
| `acknowledge`      | none                          | Put the complete answer in `reply`, end the session |

`acknowledge` covers short social closers: thanks, praise, confirmation,
farewell or an explicit stop. It answers once and ends the session, so the
microphone and LED are not re-armed. Weather answers and device commands also
end the session.

The reply is always written by the model, never assembled from templates by
capsulad. Facts already in the prompt context need only this first call: local
date and time, and cached home weather for today, tomorrow and the day after
tomorrow. For a named city, an explicit time zone, a forecast day outside that
cached window, or an empty cache, the local tool runs first and a short second
LLM call turns its result into a spoken sentence.

### 1.5. Intents and tools

Weather uses the Open-Meteo Forecast API and needs no key. Home coordinates come
from `assistant_latitude` and `assistant_longitude`. When the model supplies no
`location`, this home location is used. When it supplies a city name, the
geocoding endpoint resolves it and the forecast is fetched synchronously.

`days_ahead` is an integer from `0` to `16`; zero means today and the model maps
"tomorrow" to one and "the day after tomorrow" to two.
`assistant_weather_forecast_days` caps the cached horizon and is limited to
Open-Meteo's maximum of sixteen days.

The home forecast is refreshed in the background every
`assistant_weather_refresh_min` minutes. A value of `0` disables the cache, and
the forecast is then fetched on demand.

Time and date use the device local clock by default. For a request such as "what
time is it in New York", the model supplies an IANA time zone name in the
`timezone` slot and capsulad resolves it with `chrono-tz`.

Device commands are sent to the orchestrator and acknowledged before TTS starts.
They reuse the same `media_cmd`, `apply_volume`, LED and sound paths as gestures.
Volume updates also update the current level so a later rotate starts from the
new value. An explicit play, pause or track command sets an override so session
cleanup does not restore the state captured at activation.

`play_radio` starts a Jazz Groove stream in the radio lane. `mix1` is the
default when no channel is named. The model maps "два", "2" and "mix two" to
`mix2`, and "для сну" or "for sleep" to `dreams`; the same aliases are
normalized locally so ASR spelling variants select the right channel. Radio
takes over the speaker: it stops the local music queue and pauses a connected
phone. An explicit play, pause or track command stops radio instead. Stream
URLs are configurable, and the worker reconnects automatically after a network
drop.

`venice` selects Venice Classic Radio (VCR Auditorium): Italian classical music
from Venice, without ads. Phrases such as "класична музика Венеція", "радіо
Венеція", "італійська класика" and "Italy classical" map to this channel. The
second station stream (VCR Classica+) is available by overriding
`radio_venice_url` in the config.

### 1.6. Response playback

During playback:

1. The LED switches to `listening` mode with an RMS indicator.
2. The text is sent to Deepgram TTS; the default model is `flux-hannah-en`
   (English Hannah), changed with `assistant_tts_model`.
3. The resulting MP3 audio is played through `awsm_sink` with PCM gain matching
   `sys_volume`.

### 1.7. Follow-up

After an answer, the assistant can accept another request without another
trigger.

To do so, it plays the same acknowledgement signal and starts a new audio
capture cycle.

### 1.8. Session end

When the session ends, the daemon:

1. Sets the LED level to 0.
2. Releases the LED owner with `clear_owner(Assistant)`.
3. Disables local A2DP ducking (`duck=false`).
4. Restores Bluetooth playback via AVRCP Play if it was playing before the
   assistant was activated.
5. Restores local playback through MusicLane if the queue was playing before
   activation.

Steps 4 and 5 are skipped when the user explicitly changed playback with a voice
command during the session. The explicit command wins over the captured
baseline.

## 2. Keys and files

### 2.1. Secrets file

Create `/data/capsula/config/assistant.env` on the device:

```sh
adb shell 'cat > /data/capsula/config/assistant.env <<EOF
DEEPGRAM_API_KEY=...
LLM_API_KEY=...
EOF
chmod 600 /data/capsula/config/assistant.env'
```

The file must contain API keys in KEY=value format. `export KEY=value`, quotes,
and trailing comments separated by `" #"` are also supported. Empty values are
ignored.

### 2.2. API key variables

| Key                | Purpose                                                 |
|--------------------|---------------------------------------------------------|
| `DEEPGRAM_API_KEY` | One token for STT and TTS; separate keys are not supported. |
| `LLM_API_KEY`      | Key for the OpenAI-compatible LLM endpoint from the config. |

Both keys are required. The endpoint and model are set with the config keys
`assistant_llm_url` and `assistant_llm_model`.

### 2.3. Loading and validation

Keys are read once when capsulad starts. After changing the file, the daemon
must be restarted.

If the file is missing or required keys are unset:

- the daemon writes a warning to the log;
- `long_press` remains available only as a UI effect, without starting a voice
  request;
- the wake word watcher is not started even if it is enabled in the config;
- `capsulad --check` reports `voice assistant: unavailable (...)` without
  revealing secrets, but still succeeds: keys are not fatal for the check.

### 2.4. Permissions

The recommended file mode is 0600.

If any access bit is set for the group or other users, the daemon prints a
warning. This does not block loading the keys: they are still read.

## 3. System prompt

The prompt is stored in the plain-text file
`/data/capsula/config/assistant_prompt.txt`. The daemon rereads it before every
LLM request, so changes take effect without a restart.

```sh
adb shell 'cat > /data/capsula/config/assistant_prompt.txt <<EOF
You are a voice assistant on a smart speaker. Reply in English briefly and conversationally, without numbers.
EOF
chmod 644 /data/capsula/config/assistant_prompt.txt'
```

The built-in prompt is used if the file is missing, empty, contains invalid
UTF-8, or exceeds 8 KiB.

Prompt contents are never written to the log. The file contains no secrets and
the recommended mode is 0644.

The requirement to answer without numbers comes from a limitation of speech
synthesis: Deepgram Flux does not normalise numbers and dates.

The response language comes from this file only. `assistant_stt_language`
controls recognition and does not change answers. For Russian, write the prompt
in Russian, set `assistant_stt_language=ru` (or `multi`) and choose a Russian
`assistant_tts_model`.

## 4. Configuration

Assistant parameters are stored in `/data/capsula/config/capsulad.conf`. They
cannot be changed through environment variables: the only exceptions are
`CAPSULA_CONFIG_FILE`, `CAPSULA_LOG`, `CAPSULA_GAMMA`,
`CAPSULA_BT_AUTO_POWER`, and `CAPSULA_LED_DRY`. A full example with defaults is
installed as `/data/capsula/config/capsulad-example.conf`.

| Key                                   | Default                             | Purpose                                            |
|---------------------------------------|-------------------------------------|----------------------------------------------------|
| `assistant_enabled`           | `1`                                 | Try to load keys at startup                        |
| `assistant_env`               | `<data_dir>/config/assistant.env`   | Key file                                           |
| `assistant_prompt_file`       | `<data_dir>/config/assistant_prompt.txt` | Editable system prompt                        |
| `assistant_stt_url`           | `https://api.deepgram.com/v1/listen` | STT endpoint                                       |
| `assistant_stt_model`         | `nova-3`                            | Deepgram model                                     |
| `assistant_stt_language`      | `en`                                | Recognition language                               |
| `assistant_llm_url`           | `https://api.deepseek.com/chat/completions` | OpenAI-compatible LLM endpoint           |
| `assistant_llm_model`         | `deepseek-flash`                    | Model without thinking                            |
| `assistant_tts_url`           | `https://api.deepgram.com/v2/speak` | TTS endpoint                                       |
| `assistant_tts_model`         | `flux-hannah-en`                    | English Hannah voice (Flux)                        |
| `assistant_latitude`          | `0`                                 | Home weather latitude; `0` with longitude `0` disables home cache |
| `assistant_longitude`         | `0`                                 | Home weather longitude                             |
| `assistant_weather_url`       | `https://api.open-meteo.com/v1/forecast` | Forecast endpoint, no API key                |
| `assistant_weather_geocode_url` | `https://geocoding-api.open-meteo.com/v1/search` | City lookup endpoint                 |
| `assistant_weather_timeout_s` | `10`                                | HTTP timeout for forecast and geocoding            |
| `assistant_weather_refresh_min` | `15`                               | Background home cache refresh; `0` disables        |
| `assistant_weather_forecast_days` | `16`                            | Forecast horizon to cache (`0..16`)                |
| `radio_jazz_mix1_url`         | Jazz Groove Mix 1 free stream       | Default radio channel URL                          |
| `radio_jazz_mix2_url`         | Jazz Groove Mix 2 free stream       | Second radio channel URL                           |
| `radio_jazz_dreams_url`       | Jazz Groove Dreams free stream      | Sleep radio channel URL                            |
| `radio_venice_url`            | Venice Classic Radio (VCR Auditorium) | Italian classical channel URL                   |
| `assistant_mic_source`        | `speex`                             | Pulse source with AEC                              |
| `assistant_sink`              | `awsm_sink`                         | Response sink                                      |
| `assistant_max_record_s`      | `120`                               | Hard cap on recording (1..600)                     |
| `assistant_stt_timeout_s`     | `30`                                | HTTP timeout for STT                               |
| `assistant_llm_timeout_s`     | `30`                                | HTTP timeout for LLM                               |
| `assistant_tts_timeout_s`     | `60`                                | HTTP timeout for TTS                               |
| `assistant_history_pairs`     | `8`                                 | user/assistant pairs in memory (1..64)             |
| `assistant_history_idle_min`  | `15`                                | Clear dialogue after inactivity                    |
| `assistant_vad_threshold`     | `0.02`                              | Minimum RMS to start an utterance (0.001..0.5)     |
| `assistant_silence_ms`        | `2500`                              | Silence before ending an utterance (200..10000)    |
| `assistant_min_listen_ms`     | `1500`                              | Minimum microphone time after speech (<=60000)     |
| `assistant_speech_timeout_ms` | `6000`                              | Wait for first speech; `0` disables this wait      |
| `assistant_followup`          | `1`                                 | Listen again after the answer                      |
| `assistant_followup_gap_ms`   | `200`                               | Pause after TTS before follow-up (<=2000)          |
| `assistant_wakeword_enabled`  | `1`                                 | Enable local wake word trigger                     |
| `assistant_wakeword_dir`      | `<data_dir>/wakeword`               | Directory with model files                         |
| `assistant_wakeword_model`    | `kws.onnx`                          | Model file in wake word directory                  |
| `assistant_wakeword_state`    | `kws_state.npz`                     | Marusia recurrent state file                       |
| `assistant_wakeword_threshold`| `0.93`                              | Trigger threshold (0.05..0.95)                     |
| `assistant_wakeword_min_hits` | `1`                                 | Positive chunks needed to trigger (1..12)          |
| `assistant_wakeword_vad_rms` | `800`                                | RMS energy gate (0..20000; 0 disables)             |
| `assistant_wakeword_cooldown_ms` | `2000`                           | Minimum gap between triggers (<=60000)             |

`--dump-config` shows all these keys with their effective values (except
secrets). The `assistant_env` line may be empty: it prints the raw
value before default path substitution, while the prompt path is printed
already resolved. The dump can be used as the basis for `capsulad.conf`.

### 4.1. Timeouts

- HTTP requests. The client applies a minimum timeout of 1 s:
  `timeout.max(1)`. A value of 0 therefore means one second, not "no timeout".
  This is project-local logic, not `ureq` behaviour.
- Start of speech. If `assistant_speech_timeout_ms` is greater than
  zero, the daemon waits for first speech for `max(speech_timeout_ms,
  min_listen_ms)`. With the defaults this is 6 s; a shorter `min_listen_ms`
  does not shorten this wait. A value of 0 disables the timer; only the 120 s
  hard limit remains.

All the timeouts listed above are set in the configuration file; environment
variables have no effect on them.

## 5. Microphone and VAD

### 5.1. Audio capture

Capture reads audio in blocks of 320 samples (20 ms at 16 kHz).

A separate keeper stream continuously reads from the PulseAudio source
`speex`. This avoids the problem where the first recording after startup,
without an active consumer, was about five times quieter. When wake word is
enabled, this stream also supplies raw 16 kHz mono PCM to the detector; no
second Pulse capture stream is opened.

Before STT, quiet recordings (peak below 12000) are amplified to a peak of
about 24000, but by no more than a factor of 4.

The WAV is built with a true 16 kHz sample rate and one channel. There is no
artificial speed-up through the WAV header or repeated resampling.

### 5.2. Adaptive VAD

Thresholds are derived from the background noise level and the speech level:

- Utterance start: `max(gate, noise * 2, 0.008)`, confirmed by 4 consecutive
  frames (80 ms). A knock or a cup clink is shorter and does not open it.
- Utterance end: `max(gate * 0.5, noise * 1.2 + margin).min(speech *
  0.8)`, where `margin = max(speech - noise, 0) * 0.25`. A short burst during
  the trailing pause needs 3 consecutive frames (60 ms) to reset it, so an
  impulse does not postpone the close.

After silence is detected, the utterance ends after
`assistant_silence_ms` (2500 ms by default), but not earlier than 20 ms.

`assistant_min_listen_ms` (1.5 s by default) is counted from the moment speech
is first detected, not from the trigger. If VAD sees the end of an utterance
earlier, the microphone stays open until this minimum has elapsed, and speech
can open the utterance again. Waiting for the first speech is still controlled
by `assistant_speech_timeout_ms` (6 s by default). The maximum recording
duration is limited to 120 s. Both parameters are config keys, not environment
variables.

### 5.3. Capture results

- `Captured` - audio was captured successfully;
- `NoSpeech` - no speech was detected;
- `Cancelled` - capture was cancelled.

## 6. Memory and follow-up

### 6.1. Conversation history

History is kept only in process memory: the last 8 `user/assistant` pairs. It
is cleared after 15 minutes of inactivity. History is never written to disk.

The current question is added to the intent call before the LLM call, and the
`user/assistant` pair is added to history only after a successful response.
This prevents the model from answering a previous question. Previous answers
are passed as plain context in one user message, not as `assistant` messages:
the model must always copy the JSON envelope format, not the spoken replies.

### 6.2. Follow-up

After a successful answer, if `assistant_followup=1` and the turn was
not cancelled, the daemon:

1. Waits 200 ms.
2. Repeats the listening_start signal (LED and sound).
3. Opens the microphone again without a `long_press`.

The follow-up result depends on how processing goes:

- Speech started but STT, LLM, or TTS failed: `listening_error` is played;
- Speech did not start before the follow-up wait timer expired: the session
  ends without an error;
- The first trigger ended in silence: `listening_error` is played.

`assistant_followup=0` in the config disables repeated listening. A turn that
selected `get_weather` or `acknowledge`, or executed a device command (volume,
mute, playback), also ends the session after its spoken answer, so the assistant
LED is released.

## 7. LED, sound, and cancellation

### 7.1. LED and sound effects

- `listening_start` is a one-shot effect on trigger and on each follow-up.
  Because the first frames are dark, control of the LED moves to the RMS
  animation after 180 ms. Audio capture is already running by then.
- `thinking_loop` is a looping animation from successful STT until the response
  text arrives. It is cancelled when the assistant is started again.
- `listening` is a 100-frame animation. A frame is selected from the current
  RMS every 20 ms; both microphone RMS and response PCM are taken into
  account.
- `listening_error` is a one-shot effect for non-cancelled errors.

All effects use `LedOwner::Assistant` at priority 2: above Volume and Gesture,
but below Bluetooth events and PairingIntro. A volume frame requested during an
assistant answer is deferred until the assistant releases the LEDs; the deferred
frame gets the same `volume_led_off_ms` timer as an immediate one.

### 7.2. Cancellation

There are two cancellation mechanisms:

- A normal Tap sets the cancel flag and clears sounds and LEDs. The task is
  not interrupted with `abort()`, so it can perform cleanup: unmute and
  restore playback.
- A new `long_press`, a wake word trigger, or shutdown calls `abort()`. The
  orchestrator separately releases the LED owner and stops sounds. The playback
  state of the previous turn is preserved for later restoration.

Cancellation is checked between blocking stages. During an HTTP request it
therefore takes effect only after the request finishes or times out.

## 8. Music

The A2DP transport is not disconnected. Before `Pause`, the service reads
`MediaPlayer1.Status` to know whether music was playing before the trigger;
the initial decision is preserved even if a later trigger cancelled the
previous turn.

See section 2.6 in [bluetooth.md](bluetooth.md).

| AVRCP state before trigger        | After the answer        |
|-----------------------------------|-------------------------|
| playing                           | unmute -> AVRCP Play    |
| paused / stopped / ready          | unmute only             |
| no status, but Pause delivered    | unmute -> Play          |
| AVRCP unavailable                 | unmute only             |

`AssistantResume` deliberately bypasses the usual `AvrcpResult ->
MusicCommand::Toggle` chain. Otherwise local music the user never started
could be launched instead of restoring Bluetooth playback.

### 8.1. Local queue

MusicLane status is polled alongside AVRCP through `MusicStatusProbe`.
Responses are handled both in the idle loop and between playback frames, so
the check works even while a track is active.

`MusicStatus` contains only the playing and paused states plus the derived
`is_playing()` method.

If the queue was playing before the trigger, the daemon preserves the
`local_restore_play` baseline across cancelled turns. The trigger sends
`MusicCommand::Pause`, and cleanup sends `MusicCommand::Play` only if playback
was active before the assistant was activated.

`Stop` is not used because it would reset the track position. If the queue is
unavailable or was already paused, no restoration is performed.

Regression tests for this behaviour are described in [`testing.md`](testing.md).

## 9. Verification

Check configuration and audio devices:

```sh
capsulad --check
capsulad --dump-config | grep ASSISTANT
pactl list short sources | grep speex
pactl list short sinks | grep awsm_sink
```

`capsulad --check` checks for keys and reports the voice assistant status:
`keys present` or `unavailable`. It also reports whether the wake word models
load successfully. Missing keys or models do not make the check fatal.

### 9.1. Manual end-to-end test

The full cycle with real API keys is verified on the device:

1. Trigger the assistant with `long_press` (or the configured wake word) and
   say nothing.
2. Make sure `listening_error` appears.
3. Check that music playing before the trigger resumed.
4. Check the log for `assistant thinking LED started` and
   `assistant follow-up acknowledgement played`.
5. For wake word, check the log for `wake word trigger` and make sure TTS output
   does not trigger a second turn.

Automated tests cover config parsing, conversation history, WAV, RMS/VAD, and
playback restoration policy. There is no end-to-end test with real HTTP
requests.

For details see [`testing.md`](testing.md).

## 10. Wake word

Wake word detection runs locally through `tract-onnx` on the mic keeper's
continuous 16 kHz mono stream. Detection is paused while an assistant turn owns
the microphone and reset before it resumes.

Place `kws.onnx` and `kws_state.npz` in the wake word directory. The source
model is the speaker's own `/usr/share/voice-agent/model.bin`. Use the one-time
helper script; it pulls the model from adb and converts it with the vendored
scripts in `deploy/wakeword/`:

```sh
./deploy/prepare-marusia-wakeword.sh
adb shell 'mkdir -p /data/capsula/wakeword'
adb push dist/wakeword/kws.onnx /data/capsula/wakeword/
adb push dist/wakeword/kws_state.npz /data/capsula/wakeword/
```

The helper requires `python3`, `numpy`, `tflite`, and `onnx`. Manual conversion:

```sh
adb pull /usr/share/voice-agent/model.bin model.bin
python3 deploy/wakeword/tflite_export.py model.bin marusia
python3 deploy/wakeword/tflite_to_onnx.py marusia marusia/kws.onnx
adb push marusia/kws.onnx /data/capsula/wakeword/
adb push marusia/kws_state.npz /data/capsula/wakeword/
```

```text
assistant_wakeword_enabled=1
assistant_wakeword_model=kws.onnx
assistant_wakeword_state=kws_state.npz
assistant_wakeword_threshold=0.93
assistant_wakeword_min_hits=1
```

`assistant_wakeword_vad_rms` is an RMS energy gate. Set it to `0` to disable it.
`assistant_wakeword_cooldown_ms` limits repeated triggers. Missing or invalid
model files disable only the wake word trigger.

`kws.onnx` and `kws_state.npz` are generated once by
`deploy/prepare-marusia-wakeword.sh`; they are not stock vendor files. For host
tests, `just model-pull` copies the already-generated files from the speaker's
`/data/capsula/wakeword` into the gitignored
`tests/fixtures/device-data/wakeword/`. `just model-test` then fails if the
files are missing and otherwise loads the model through the real tract backend
and runs one silent chunk.

The source `model.bin` is proprietary vendor data. `kws.onnx` and
`kws_state.npz` are derived from it. This project does not bundle or download
either form; the operator supplies the source model and is responsible for the
license.
