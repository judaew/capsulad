---
revision: capsulad 1.1.0
---

# Architecture

## 1. Goal and scope

The target platform is Capsula v14: RK3308, AArch64, glibc 2.33, Buildroot
with BusyBox init. The project fully replaces the local control plane of the
stock `voice-agent` without changing rootfs (due to constraints): all writes
land in the overlay `upper` after `pivot_root`.

### 1.1 Architectural decisions

The project consists of the `capsulad` daemon and five small utilities for
debugging.

`capsulad` is deliberately implemented as a monolith: no microservices and no
separate socket services and **no custom IPC**. Modules interact through direct
calls, cloneable handles, channels, and `tokio::sync::broadcast` inside a
single process. Stable in-crate stack contracts are aggregated by
[`Capsula`](api.md); `EventBus` fans out `DaemonEvent`. No microservices.

The daemon combines the **control plane** (device control) and the **data
plane** (stream processing). Both parts run in the same process.

## 2. Components

The project contains the `capsulad` daemon and five helper utilities:

- capsulad: the main daemon - event bus, `GestureRouter`, LED arbitration,
  `VolumeController`, BlueZ service, A2DP worker, `Capsula`, and assistant;
- ledctl: diagnostics and control of LED channels;
- animctl: parsing, seeking, and playback of stock JSON animations;
- touchctl: streaming gestures and replaying raw evdev records;
- capplay: decoding audio files and s16le streams from stdin;
- capbt: one-shot D-Bus operations with BlueZ (discovery, connection, AVRCP
  commands).

All binaries are installed in `/usr/bin`. See [`cli.md`](cli.md) for details.

## 3. Data paths

```mermaid
flowchart LR
    Phone[Phone] -->|A2DP| BT[bluetoothd]
    Phone -->|AirPlay 1 / RAOP| AP[shairplay]
    BT -->|D-Bus endpoint + transport fd| DAEMON[capsulad]
    AP -->|decoded PCM| DAEMON
    Panel[Touch panel] -->|evdev| TOUCH[SessionTracker]
    Mic[gpio-keys] -->|EV_SW| TOUCH
    TOUCH -->|Gesture / MicSwitchEvent| GS[GestureSource]
    GS -->|DaemonEvent + broadcast| ORCH[Orchestrator]
    BT -->|BtEvent| ORCH
    AP -->|AirplayEvent| ORCH
    ORCH -->|BtCommand via BtHandle| BT
    ORCH -->|AVRCP via BtHandle / VolumeApi pactl| OUT[Volume]
    DAEMON -->|RTP -> LATM -> AAC -> s16le| PA[PulseAudio `master`]
    ORCH -->|SoundsLane / MusicLane / TTS| PA
    ORCH -->|sysfs| LED[LED ring]
    ORCH -->|LED commands via LedOwner| LM[LedManager]
    LM --> LED
```

### 3.1 Bluetooth audio (custom data plane)

`capsulad` implements Bluetooth audio reception and processing itself. It
manages the A2DP connection through BlueZ, receives the audio stream, and
passes decoded audio to PulseAudio for playback.

While the assistant is answering, incoming audio is ducked without
interrupting the stream or losing synchronisation.

Implementation details are in [`bluetooth.md`](bluetooth.md).

### 3.1.1 AirPlay 1 (RAOP) receiver

`capsulad` can also act as an AirPlay 1 (RAOP) audio receiver via the
`shairplay-rust` library. The receiver registers `_raop._tcp`, accepts
connections, and writes decoded PCM to the PulseAudio `master` sink. AirPlay
client volume is mapped to `mus_volume`.

AirPlay 2 is not supported in v1.

### 3.2 Gestures and actions

The system combines micro-contacts of the touch panel into gestures,
classifies them, and passes the result to the orchestrator. `touch` emits recognized `Gesture` / `MicSwitchEvent`;
`GestureSource` publishes gestures; `GestureRouter` maps `Gesture` to
`GestureEffects`; `Orchestrator` applies those effects. No policy is embedded
in `touch`. no `Extension`.

Actions can control playback, volume, Bluetooth connections, the assistant,
and device indicators.

Gesture recognition and the corresponding actions are described in
[`gestures.md`](gestures.md).

### 3.3 Assistant

The assistant is activated by a `long_press` on the touch panel or by the
optional wake word trigger. Once activated, it temporarily pauses or ducks
playback, captures audio from the microphone, processes the request, and plays
back a voice response. Both triggers use the same orchestrator path.

Speech recognition, request processing, and speech synthesis use external
services. The model selects a compact intent and may use local tools for weather
and time facts. While the assistant is running, normal playback is ducked but
the Bluetooth connection remains active.

After the request completes or is cancelled, the previous audio playback
state is restored. An explicit voice command to play, pause or change track
overrides that restore baseline.

See [`assistant.md`](assistant.md) and [`api.md`](api.md). no `Extension`.

## 4. Internal structure

The daemon code is split into modules by function:

- config: loading and validation of configuration;
- led and anim: LED control and animation playback;
- touch: touch input processing and gesture recognition;
- audio and player: audio processing, playback of sounds and music, and internet radio (Jazz Groove, Venice Classic Radio);
- bluetooth: Bluetooth interaction through BlueZ;
- assistant: voice request handling and dialogue management;
- daemon: `Capsula`, `EventBus`, `GestureRouter`, `VolumeController`,
  subsystem coordination, event handling, and action execution;
- cli: shared facilities for diagnostic utilities;
- error, logging, and fsutil: error handling, logging, and file operations.

All configurable parameters are described in the configuration file.
Environment variables remain only for service/diagnostic purposes:
`CAPSULA_CONFIG_FILE`, `CAPSULA_LOG`, `CAPSULA_GAMMA`,
`CAPSULA_BT_AUTO_POWER`, `CAPSULA_LED_DRY`.

### 4.1 Device resources

Stock animations and sounds are loaded from `/usr/share/voice-agent`. The six
fixtures required by tests are stored locally in `tests/fixtures/device-data/`
(not in the repo); they can be refreshed from the speaker with
`deploy/pull-fixtures.sh`.

A missing required asset makes `capsulad --check` fail (code `1`): the daemon
would not be able to play the corresponding indicator or sound.

## 5. Concurrency and component interaction

The daemon uses several concurrent workers to handle events, touch input,
audio, Bluetooth, and LED animations.

Components own their state and receive commands through channels.
`Capsula` passes cloneable handles; `EventBus` and `GestureSource` fan out.
This avoids concurrent modification of internal state by different workers.

Background operations support cancellation and controlled shutdown. The main
loop coordinates component events and process shutdown signals.

Dedicated synchronisation mechanisms ensure correct completion of animations,
management of playback queues, and cancellation of assistant requests.

### LED arbitration

| Priority | Owner                     |
|---------:|---------------------------|
|        1 | BtEvent, PairingIntro; custom priority 1 |
|        2 | Assistant, PairingWaiting; custom priority 2 |
|        3 | Volume; custom priority 3 |
|        4 | Gesture; custom priority 4 |

`LedOwner` is non-closed; `LedOwner::custom(id, priority)`,
`LedPriority`, `OwnerId`, `with_priority`. Lower number wins.
A higher-priority request displaces an active animation with lower priority.
Lower-priority requests are rejected, except for volume frames, which are
deferred until they can be shown.

Every animation run has its own generation. Turn-off timers and completion
events can release the active owner only when the generation matches. This
prevents a stale timer or completion event from affecting a new animation.

Cancelling an animation also releases its owner.

## 6. Configuration

Configuration is loaded in the following order:

1. Defaults (`Config::default()`);
2. `/data/capsula/config/capsulad.conf` (or the path from
   `CAPSULA_CONFIG_FILE`);
3. Five environment variables with the highest priority:
   `CAPSULA_CONFIG_FILE` (selects the file), `CAPSULA_LOG` (log level),
   `CAPSULA_GAMMA`, `CAPSULA_BT_AUTO_POWER`, `CAPSULA_LED_DRY`.

Other `CAPSULA_*` variables are ignored. Unknown keys in the file produce a
warning and are ignored. Values are checked while parsing, and some
parameters undergo additional semantic validation at startup.

An example with all defaults is installed as
`/data/capsula/config/capsulad-example.conf`. The installer does not create or
overwrite the active `capsulad.conf`.

Assistant secrets are stored separately in
`/data/capsula/config/assistant.env` (`DEEPGRAM_API_KEY`, `LLM_API_KEY`). They
are not part of Config and are never printed to logs.

## 7. Runtime environment

`capsulad` runs in the vendor environment based on Buildroot, BusyBox, and
SysV init.

Main system components:

- PulseAudio 16.1: the system audio server with its own processing chain and
  ALSA output;
- BlueZ 5.65: the Bluetooth stack with A2DP and AVRCP support;
- glibc 2.33: the maximum glibc version compatible with vendor binaries and
  the cross-compilation target.

The environment has a limited set of system utilities and libraries. In
particular, `flock`, `bluetoothctl`, and `btmgmt` are missing. FFmpeg and
libsbc are present but are deliberately not used by this project.
