<div align="center">

# capsulad

**A local control plane for the Capsula v14 smart speaker, written from scratch in Rust.**

[![Rust](https://img.shields.io/badge/rust-000000?style=flat-square&logo=rust&logoColor=white)](https://www.rust-lang.org/)
[![Edition](https://img.shields.io/badge/edition-2024-000000?style=flat-square&logo=rust&logoColor=white)](https://doc.rust-lang.org/edition-guide/rust-2024/index.html)
[![Platform](https://img.shields.io/badge/platform-aarch64%20%7C%20glibc%202.33-2f855a?style=flat-square)](docs/deployment.md)
[![License](https://img.shields.io/badge/license-LGPL--3.0--or--later-2563eb?style=flat-square)](LICENSE)

</div>

> [!NOTE]
> This project is developed with AI assistance. Design decisions, code changes,
> and releases are reviewed and accepted by a human maintainer.

> [!IMPORTANT]
> This is a home project built for one specific speaker - mine. It implements
> exactly the features I need, and it is also an experiment in what can be
> built with agent-driven programming. Please do not take it seriously as a
> general-purpose product. It does, however, work remarkably well.

## What capsulad is

`capsulad` is a replacement for the speaker's built-in vendor control logic -
the stock `voice-agent` control plane. Instead of patching around it, the
project reimplements the local stack in one Rust daemon and owns the full path
from input to output.

In short:

- **Bluetooth audio on our terms** - A2DP, AAC-LC Sink over BlueZ, AVRCP.
- **AirPlay 1** - an RAOP receiver that registers `_raop._tcp` and plays audio
  from Apple devices.
- **Touch interface** - tap, double tap, triple tap, swipe, rotate and long
  press, with a microphone mute toggle and consistent sounds and LED feedback.
- **An LED ring** - stock JSON animations, priority arbitration between owners,
  volume indicators and safe cancellation.
- **A voice assistant** - Marusia wake word, adaptive VAD, cloud STT/LLM/TTS,
  compact device intents and correct restoration of whatever was playing
  before.
- **Local playback plus internet radio** - a small music queue, system sound
  cues, and voice-selectable Jazz Groove and Venice Classic Radio channels.

No microservices, **no custom IPC** and no extra moving parts: the control plane
and the data plane live in a single process. Stable in-crate stack APIs and
`Capsula` are in [`docs/api.md`](docs/api.md); no `Extension`.

## What it does

### Bluetooth audio

`capsulad` negotiates A2DP directly with BlueZ and implements its own AAC-LC
Sink. It receives the RTP stream, assembles the AAC `AudioMuxElement`, decodes
it with Symphonia and writes s16le PCM to PulseAudio.

- AAC-LC over SBC for better perceived quality and stability with multiple
  connected devices.
- Configurable maximum AAC bit rate, 240 kbps by default.
- AVRCP playback state, track switching and volume synchronisation.
- Pairing window, automatic adapter power and a `capbt` toolbox for one-shot
  BlueZ operations.
- Assistant ducking that keeps the A2DP transport alive and in sync instead of
  stopping it.

### AirPlay 1

An RAOP receiver built on `shairplay-rust`, with configurable advertisement
name, port and PulseAudio buffering. AirPlay client volume changes are applied
to the music volume and shown on the LED ring. AirPlay 2 is out of scope.

### Gestures

The touch panel is treated as a gesture surface, not as a set of buttons.

| Gesture | Action |
|---------|--------|
| Tap | Cancel the assistant, otherwise pause playback |
| Double tap | Play or resume |
| Triple tap | Enter Bluetooth pairing mode |
| Swipe left / right | Previous / next track |
| Rotate | Volume, with sound and LED feedback |
| Long press | Start the voice assistant |
| Microphone switch | Mute or unmute with animation and sound |

Micro-contacts are merged into sessions, filtered for noise, and classified
with geometry and timing rules that match the real panel.

### LEDs and animation

Stock JSON animations drive the 36-channel ring and the top indicator,
including value-driven effects such as the volume ring. Bluetooth and AirPlay
volume changes are shown on the LEDs, and `ledctl` exposes the hardware for
diagnostics.

### Sound, music and radio

Symphonia decoding covers FLAC, MP3, Ogg Vorbis, Ogg Opus, WAV, M4A/AAC and
ALAC. Local sounds, the music queue and TTS share PulseAudio without fighting
over the device.

Internet radio is part of the same playback model:

- Jazz Groove Mix 1, Mix 2 and Dreams;
- Venice Classic Radio, with the second VCR stream available by configuration;
- automatic reconnect after a network drop;
- radio selection through the assistant, for example "play radio groove jazz",
  just "jazz", "радіо класичної музики Венеції" or "радіо класична музика
  Італія".

### Voice assistant

Activate it with a long press or the local wake word. The wake word is
"Marusia"; training an alternative word is postponed. From there the daemon
handles the complete conversation:

- adaptive VAD and 16 kHz mono capture from the AEC-enabled `speex` source;
- Deepgram `nova-3` STT with low-confidence words marked for the model;
- a compact JSON intent from an OpenAI-compatible LLM endpoint;
- local facts and tools for weather, date and time;
- Deepgram Flux TTS playback;
- follow-up listening without another trigger;
- Bluetooth and local music restoration when the session ends.

Supported intents include weather, current time and date, absolute and relative
volume, mute, play, pause, next and previous track, radio channels, social
acknowledgement and free-form chat. Explicit playback commands during a session
win over the state captured at activation.

### Local wake word

The speaker's local `marusia` model was reused and converted only to keep the
project simple and avoid training a new one. It runs locally through
`tract-onnx`; a missing model disables only the wake word trigger.

## Project layout

The project ships one multicall binary. The daemon is the default mode; the
diagnostic tools are subcommands.

| Command | Purpose |
|---------|---------|
| `capsulad` | The daemon: events, orchestration, audio, Bluetooth, LEDs, assistant |
| `capsulad ledctl` | Inspect and control LED channels, the ring and the light sensor |
| `capsulad animctl` | Parse, seek and play stock JSON animations |
| `capsulad touchctl` | Stream gestures or replay raw evdev captures |
| `capsulad capplay` | Exercise the Symphonia -> PulseAudio chain |
| `capsulad capbt` | One-shot BlueZ operations over D-Bus |

All logic lives in the library. There is no socket IPC between the daemon and
the tools; each tool talks to sysfs, evdev, PulseAudio or D-Bus directly.

```mermaid
flowchart LR
    Phone[Phone] -->|A2DP AAC| BT[BlueZ]
    Phone -->|AirPlay 1| AP[RAOP receiver]
    BT -->|D-Bus + transport| D[capsulad]
    AP -->|PCM| D
    Panel[Touch panel] -->|evdev| D
    Mic[Microphone switch] -->|evdev| D
    D -->|PCM| PA[PulseAudio]
    D -->|sysfs| LED[LED ring]
    D -->|D-Bus / AVRCP| BT
    D -->|HTTPS| Cloud[Assistant services]
```

## Configuration

Configuration lives in one lowercase-key file:

```text
/data/capsula/config/capsulad.conf
```

Defaults are always valid, unknown keys produce a warning, and only five
environment variables remain as service or diagnostic overrides:
`CAPSULA_CONFIG_FILE`, `CAPSULA_LOG`, `CAPSULA_GAMMA`,
`CAPSULA_BT_AUTO_POWER` and `CAPSULA_LED_DRY`.

Two commands make the state inspectable:

```sh
capsulad --check        # probe subsystems and required assets
capsulad --dump-config  # print the effective configuration
```

Assistant secrets live separately in `/data/capsula/config/assistant.env` and
are never printed.

## Build and deploy

The build targets AArch64 with glibc 2.33. A Nix dev shell is available, but a
normal host build works too.

```sh
nix develop    # optional
just check     # formatting, clippy and the full test suite
just release   # cross-compiled release build
just deploy    # build, package and push to the connected speaker
```

After deployment:

```sh
capsulad --check
capsulad --dump-config
/etc/init.d/S97capsulad.sh status
```

See [`docs/deployment.md`](docs/deployment.md) for the overlay model, install
and rollback details.

## Documentation

- [Architecture](docs/architecture.md)
- [Internal API](docs/api.md)
- [CLI reference](docs/cli.md)
- [Bluetooth](docs/bluetooth.md)
- [Gesture control](docs/gestures.md)
- [Voice assistant](docs/assistant.md)
- [Device constants](docs/device-constants.md)
- [Hardware unknowns](docs/hardware-unknowns.md)
- [Deployment](docs/deployment.md)
- [Testing](docs/testing.md)
- [Limitations and technical debt](docs/limitations.md)

## License

Capsula is licensed under the GNU Lesser General Public License v3.0 or later.
See [LICENSE](LICENSE).

Vendor assets, stock animations and the source wake word model are not part of
this repository. The project only reuses files that were already on the
speaker from the start.
