---
revision: capsulad 1.0.0
---

# Voice assistant

The assistant is activated by the `long_press` gesture (holding for >= 700 ms
within 60 px). This is the only activation method in v1: no wake word is
implemented. There were plans to use the stock TFLite model (trained for the
word "Марусю"), but it could not be adapted for this project. Here, request
processing happens in the cloud. Only VAD and audio playback run locally.

## 1. Pipeline

### 1.1. Activation

After a `long_press` the daemon:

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

The A2DP transport stays connected throughout.

See section 2.6 in [bluetooth.md](bluetooth.md).

### 1.2. Audio capture

The daemon opens the PulseAudio source `speex` with:

- sample rate 16 kHz;
- one channel (mono);
- AEC and beamforming enabled.

The six physical microphones are processed in PulseAudio: capsulad receives an
already beamformed mono stream and does no mixing of its own. The WAV for STT
declares exactly 16 kHz / 1 channel, as Deepgram expects.

Adaptive VAD detects the boundaries of the voice request.

### 1.3. Request recognition

The WAV file is sent to Deepgram STT with:

- model `nova-3`;
- language `en` (default, changed with
  `CAPSULA_ASSISTANT_STT_LANGUAGE`);
- formatting `smart_format`.

### 1.4. Response generation

While the LLM prepares the answer, the looping `thinking_loop` LED animation
is shown.

The request text is passed to an OpenAI-compatible LLM endpoint through
`chat/completions`:

- default endpoint DeepSeek, model `deepseek-flash`;
- both values can be changed in the config;
- thinking mode is explicitly disabled for speed.

### 1.5. Response playback

During playback:

1. The LED switches to `listening` mode with an RMS indicator.
2. The text is sent to Deepgram TTS; the default model is `flux-hannah-en`
   (English Hannah), changed with `CAPSULA_ASSISTANT_TTS_MODEL`.
3. The resulting MP3 audio is played through `awsm_sink` with PCM gain matching
   `sys_volume`.

### 1.6. Follow-up

After an answer, the assistant can accept another request without another
`long_press`.

To do so, it plays the same acknowledgement signal and starts a new audio
capture cycle.

### 1.7. Session end

When the session ends, the daemon:

1. Sets the LED level to 0.
2. Releases the LED owner with `clear_owner(Assistant)`.
3. Disables local A2DP ducking (`duck=false`).
4. Restores Bluetooth playback via AVRCP Play if it was playing before the
   assistant was activated.
5. Restores local playback through MusicLane if the queue was playing before
   activation.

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
`CAPSULA_ASSISTANT_LLM_URL` and `CAPSULA_ASSISTANT_LLM_MODEL`.

### 2.3. Loading and validation

Keys are read once when capsulad starts. After changing the file, the daemon
must be restarted.

If the file is missing or required keys are unset:

- the daemon writes a warning to the log;
- `long_press` remains available only as a UI effect, without starting a voice
  request;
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

## 4. Configuration

Assistant parameters are stored in `/data/capsula/config/capsulad.conf`. They
cannot be changed through environment variables: the only exceptions are
`CAPSULA_CONFIG_FILE`, `CAPSULA_LOG`, `CAPSULA_GAMMA`,
`CAPSULA_BT_AUTO_POWER`, and `CAPSULA_LED_DRY`. A full example with defaults is
installed as `/data/capsula/config/capsulad-example.conf`.

| Key                                   | Default                             | Purpose                                            |
|---------------------------------------|-------------------------------------|----------------------------------------------------|
| `CAPSULA_ASSISTANT_ENABLED`           | `1`                                 | Try to load keys at startup                        |
| `CAPSULA_ASSISTANT_ENV`               | `<data_dir>/config/assistant.env`   | Key file                                           |
| `CAPSULA_ASSISTANT_PROMPT_FILE`       | `<data_dir>/config/assistant_prompt.txt` | Editable system prompt                        |
| `CAPSULA_ASSISTANT_STT_URL`           | `https://api.deepgram.com/v1/listen` | STT endpoint                                       |
| `CAPSULA_ASSISTANT_STT_MODEL`         | `nova-3`                            | Deepgram model                                     |
| `CAPSULA_ASSISTANT_STT_LANGUAGE`      | `en`                                | Recognition language                               |
| `CAPSULA_ASSISTANT_LLM_URL`           | `https://api.deepseek.com/chat/completions` | OpenAI-compatible LLM endpoint           |
| `CAPSULA_ASSISTANT_LLM_MODEL`         | `deepseek-flash`                    | Model without thinking                            |
| `CAPSULA_ASSISTANT_TTS_URL`           | `https://api.deepgram.com/v2/speak` | TTS endpoint                                       |
| `CAPSULA_ASSISTANT_TTS_MODEL`         | `flux-hannah-en`                    | English Hannah voice (Flux)                        |
| `CAPSULA_ASSISTANT_MIC_SOURCE`        | `speex`                             | Pulse source with AEC                              |
| `CAPSULA_ASSISTANT_SINK`              | `awsm_sink`                         | Response sink                                      |
| `CAPSULA_ASSISTANT_MAX_RECORD_S`      | `120`                               | Hard cap on recording (1..600)                     |
| `CAPSULA_ASSISTANT_STT_TIMEOUT_S`     | `30`                                | HTTP timeout for STT                               |
| `CAPSULA_ASSISTANT_LLM_TIMEOUT_S`     | `30`                                | HTTP timeout for LLM                               |
| `CAPSULA_ASSISTANT_TTS_TIMEOUT_S`     | `60`                                | HTTP timeout for TTS                               |
| `CAPSULA_ASSISTANT_HISTORY_PAIRS`     | `8`                                 | user/assistant pairs in memory (1..64)             |
| `CAPSULA_ASSISTANT_HISTORY_IDLE_MIN`  | `15`                                | Clear dialogue after inactivity                    |
| `CAPSULA_ASSISTANT_VAD_THRESHOLD`     | `0.02`                              | Minimum RMS to start an utterance (0.001..0.5)     |
| `CAPSULA_ASSISTANT_SILENCE_MS`        | `2500`                              | Silence before ending an utterance                 |
| `CAPSULA_ASSISTANT_MIN_LISTEN_MS`     | `6000`                              | Minimum microphone time (<=60000)                  |
| `CAPSULA_ASSISTANT_SPEECH_TIMEOUT_MS` | `6000`                              | Wait for first speech; `0` disables this wait      |
| `CAPSULA_ASSISTANT_FOLLOWUP`          | `1`                                 | Listen again after the answer                      |
| `CAPSULA_ASSISTANT_FOLLOWUP_GAP_MS`   | `200`                               | Pause after TTS before follow-up (<=2000)          |

`--dump-config` shows all these keys with their effective values (except
secrets). The `CAPSULA_ASSISTANT_ENV` line may be empty: it prints the raw
value before default path substitution, while the prompt path is printed
already resolved. The dump can be used as the basis for `capsulad.conf`.

### 4.1. Timeouts

- HTTP requests. The client applies a minimum timeout of 1 s:
  `timeout.max(1)`. A value of 0 therefore means one second, not "no timeout".
  This is project-local logic, not `ureq` behaviour.
- Start of speech. If `CAPSULA_ASSISTANT_SPEECH_TIMEOUT_MS` is greater than
  zero, the daemon waits for first speech for `max(speech_timeout_ms,
  min_listen_ms)`. By default the minimum is 6 s even if a shorter timeout is
  configured. A value of 0 disables this timer; only the 120 s hard limit
  remains.

All the timeouts listed above are set in the configuration file; environment
variables have no effect on them.

## 5. Microphone and VAD

### 5.1. Audio capture

Capture reads audio in blocks of 320 samples (20 ms at 16 kHz).

A separate keeper stream continuously reads from the PulseAudio source
`speex`. This avoids the problem where the first recording after startup,
without an active consumer, was about five times quieter.

Before STT, quiet recordings (peak below 12000) are amplified to a peak of
about 24000, but by no more than a factor of 4.

The WAV is built with a true 16 kHz sample rate and one channel. There is no
artificial speed-up through the WAV header or repeated resampling.

### 5.2. Adaptive VAD

Thresholds are derived from the background noise level and the speech level:

- Utterance start: `max(gate, noise * 2, 0.008)`.
- Utterance end: `max(gate * 0.5, noise * 1.2 + margin).min(speech *
  0.8)`, where `margin = max(speech - noise, 0) * 0.25`.

After silence is detected, the utterance ends after
`CAPSULA_ASSISTANT_SILENCE_MS` (2500 ms by default), but not earlier than 20 ms.

`CAPSULA_ASSISTANT_MIN_LISTEN_MS` (6 s by default) is the minimum time the
microphone stays open after a trigger or a follow-up restart. If VAD sees the
end of an utterance earlier, the recording is not closed: the microphone stays
open until the minimum has elapsed, and speech can open the utterance again.
Once the minimum has elapsed, `silence_ms` ends the recording. The maximum
recording duration is limited to 120 s. Both parameters are config keys, not
environment variables.

### 5.3. Capture results

- `Captured` - audio was captured successfully;
- `NoSpeech` - no speech was detected;
- `Cancelled` - capture was cancelled.

## 6. Memory and follow-up

### 6.1. Conversation history

History is kept only in process memory: the last 8 `user/assistant` pairs. It
is cleared after 15 minutes of inactivity. History is never written to disk.

The current question is added to messages before the LLM call, and the
`user/assistant` pair is added to history only after a successful response.
This prevents the model from answering a previous question.

### 6.2. Follow-up

After a successful answer, if `CAPSULA_ASSISTANT_FOLLOWUP=1` and the turn was
not cancelled, the daemon:

1. Waits 200 ms.
2. Repeats the listening_start signal (LED and sound).
3. Opens the microphone again without a `long_press`.

The follow-up result depends on how processing goes:

- Speech started but STT, LLM, or TTS failed: `listening_error` is played;
- Speech did not start before the follow-up wait timer expired: the session
  ends without an error;
- The first trigger ended in silence: `listening_error` is played.

`CAPSULA_ASSISTANT_FOLLOWUP=0` in the config disables repeated listening.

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
but below Bluetooth events and PairingIntro.

### 7.2. Cancellation

There are two cancellation mechanisms:

- A normal Tap sets the cancel flag and clears sounds and LEDs. The task is
  not interrupted with `abort()`, so it can perform cleanup: unmute and
  restore playback.
- A new long_press or shutdown calls `abort()`. The orchestrator separately
  releases the LED owner and stops sounds. The playback state of the previous
  turn is preserved for later restoration.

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
`keys present` or `unavailable`. Missing keys do not make the check fatal.

### 9.1. Manual end-to-end test

The full cycle with real API keys is verified on the device:

1. Trigger the assistant with `long_press` and say nothing.
2. Make sure `listening_error` appears.
3. Check that music playing before the trigger resumed.
4. Check the log for `assistant thinking LED started` and
   `assistant follow-up acknowledgement played`.

Automated tests cover config parsing, conversation history, WAV, RMS/VAD, and
playback restoration policy. There is no end-to-end test with real HTTP
requests.

For details see [`testing.md`](testing.md).
