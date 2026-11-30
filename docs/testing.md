---
revision: capsulad 1.0.1
---

# Testing

## 1. What is checked automatically

Current host verification state. Integration tests are split into five
binaries: `animations`, `audio_decode`, `bluez_dbus`, `cli_config`, and
`gestures`.

| Command                                     | Purpose                                                                                        |
|---------------------------------------------|------------------------------------------------------------------------------------------------|
| `cargo build`                               | Build the library and all binaries.                                                            |
| `cargo fmt --all --check`                   | Check formatting.                                                                              |
| `cargo clippy --all-targets -- -D warnings` | Static analysis with no warnings.                                                              |
| `cargo test --all-targets`                  | All tests; the main verification path.                                                         |
| `cargo test --lib`                          | Library unit tests only.                                                                       |
| `cargo test --test <name>`                  | One integration suite: `animations`, `audio_decode`, `bluez_dbus`, `cli_config`, or `gestures`. |

```sh
cargo fmt --all --check
cargo clippy --all-targets -- -D warnings
cargo test --all-targets
```

The same checks are wrapped in the `Justfile`: `just check`, `just test`,
`just release`, `just package`, and so on. Run `just --list` for the full set
inside the Nix dev shell.

Unit tests live in the same modules as the code (`#[cfg(test)]`), so they
check internal invariants not reachable through the public API. Integration
tests are separate binaries in `tests/` that use the crate's public API.

### 1.1. Unit test coverage

- **Configuration:** defaults, config file, whitelist of five environment
  variables (`CAPSULA_CONFIG_FILE`, `CAPSULA_LOG`, `CAPSULA_GAMMA`,
  `CAPSULA_BT_AUTO_POWER`, `CAPSULA_LED_DRY`), `--dump-config`, semantic
  validation. Assistant secrets are not printed; unknown keys warn rather than
  fail.
- **Animations:** both timing schemes (`seconds`/`duration`), 13 colours, seek,
  frame generation, drift-free playback, cancellation, and owner release after
  `Finished`.
- **LED:** sysfs channels `led1..led39`, segment mapping, gamma, progress,
  BH1750, priority arbitration, and generation-bound `off_after`.
- **Gestures:** raw contacts, `SessionTracker`, tap/double/triple/multi limits,
  panel churn, rotate, swipe, long press, and the microphone toggle.
- **Audio:** PCM/downmix, Symphonia decoder, A2DP AAC LATM/RTP parser,
  `pa_simple` FFI, recovery from an incomplete `AudioMuxElement`.
- **Players:** sound and music queues, `MusicLane` state, status probe,
  `Pause` -> `Play` with baseline preservation.
- **Bluetooth:** zbus proxies, ObjectManager, pairing-window agent policy,
  10 s connect grace and `PairingOff` idempotence, AVRCP fallback, A2DP
  endpoint, `TryAcquire` wait limit.
- **Assistant:** key parsing, history, WAV, RMS/VAD, URL/body construction for
  STT/LLM/TTS requests (without live HTTP calls), and music restoration logic.
- **Daemon:** input rescan without a fixed sleep, explicit `shutdown` of the
  old supervisor, generation filter for late `DeviceLost` events, and a stop
  signal for readers. Both readers check it through a short `poll()`, so the
  old `touch-bridge` does not stay alive.
- **General:** JSONL/human formatters, atomic writes, typed errors.

### 1.2. Integration test coverage

| Suite          | What it checks                                                                                                                                                                                                          |
|----------------|-------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------|
| `animations`   | Real stock JSON animations (`volume.json` with 360 frames, `BT_waiting.json`, `pause_track.json`), seek boundaries, last-frame rule.                                                                                  |
| `audio_decode` | FLAC, MP3, Ogg Opus, Ogg Vorbis, WAV, M4A/AAC, correct errors on garbage and truncated FLAC.                                                                                                                            |
| `bluez_dbus`   | Private `dbus-daemon` bus: exact `UUID`/`State` property names for `MediaTransport1`, Just Works policy of our `Agent1`, and AVRCP fallback to `MediaControl1`.                                                         |
| `cli_config`   | All six CLIs exit with code `2` on a semantic config error instead of silently falling back to defaults.                                                                                                                 |
| `gestures`     | Synthetic raw evdev streams through the same `TouchPipeline` as on the device: tap limits, double/triple/multi tap, panel churn, swipe, rotate, long press (including silence after 700 ms), and the microphone toggle. |

Swipe, rotate, and long press have both unit tests and integration streams
through `TouchPipeline`. Long press is separately checked with silence after
700 ms, when no more frames arrive after the threshold is reached.

Stock fixtures used by tests live in `tests/fixtures/device-data/`; this
directory is not stored in the repo. It can be refreshed from a connected
speaker with `just fixtures [adb-serial]` (`./deploy/pull-fixtures.sh`). The
synthetic `generated.*` and `als*/` fixtures are stored in the repo and are not
changed by this script. `deploy/package.sh src` excludes `device-data/` from
the public source archive.

The converted Marusia wake-word model is a separate device fixture. It is
produced once by `deploy/prepare-marusia-wakeword.sh` from the vendor
`model.bin`; the Justfile only copies the already-generated files for tests.
`just model-pull` copies `kws.onnx` and `kws_state.npz` from the speaker into
`tests/fixtures/device-data/wakeword/` (gitignored). `just model-test` fails
when those files are missing and otherwise loads the model through the real
tract backend and runs one silent chunk. Plain `just test` skips the
wake-word check when the fixture is absent, like the other device fixtures.

### 1.3. Skip policy

Fixture tests do not fail when a file is missing: they print `fixture missing;
skipping` (or `dbus-daemon not available; skipping`) and return. A green
`cargo test --all-targets` therefore **does not prove** that all stock assets
are present in `tests/fixtures/device-data/` and does not guarantee the D-Bus
tests actually ran. For full verification, run the suite on the device or with
the fixtures present and check the output for `skipping`.

## 2. Target build

Opus goes through the pure-Rust `symphonia-opus`; there is no alternative C
backend, and decoding correctness was confirmed by a manual run on the
speaker.

The toolchain is pinned in `rust-toolchain.toml`: Rust 1.100.0 with `rustfmt`,
`clippy`, and the `aarch64-unknown-linux-gnu` target. rustup installs it on the
first cargo invocation, so no manual `rustup target add` is needed.

The target build is verified separately:

```sh
just release
just package
```

The underlying commands are `cargo-zigbuild build --release --target
aarch64-unknown-linux-gnu.2.33` and `./deploy/package.sh release`.
`package.sh release` checks that all binaries from the manifest and the
`deploy/` files are in the archive; the release directory path can also be
passed as an argument. `just deploy` builds, packages, and pushes the archive
to the connected speaker in one step.

## 3. Device verification

Automated tests do not replace a real speaker: PulseAudio, BlueZ, and evdev
exist only there. Minimum set after deployment:

```sh
adb shell capsulad --check
adb shell /etc/init.d/S97capsulad.sh status
adb shell capsulad --dump-config | head -n 40

adb shell ledctl status
adb shell ledctl test
adb shell ledctl light
adb shell ledctl ring ff0000
adb shell ledctl progress 25

adb shell touchctl --debug
adb shell touchctl --file capture.bin
adb shell animctl play BT_waiting --led
adb shell capplay /usr/share/voice-agent/13_volume_touch.flac
adb shell capbt list && adb shell capbt status
```

`animctl ... --led` writes to LEDs directly: run it only while `capsulad` is
stopped or with `CAPSULA_LED_DRY=1`. `capsulad --check` returns `0` (`check:
OK`) only when LEDs, input devices, and required assets are available. Missing
assistant keys are printed informationally (`voice assistant: unavailable`)
but do not change the code. Unavailable LEDs, input, or assets give code `1`;
a config error gives code `2`.

### Scenarios to run manually

1. **Gestures:** tap -> pause, double -> play, triple -> pairing, swipe ->
   next/prev, rotate -> volume, long press -> assistant, microphone toggle.
   Expected constants are in [`device-constants.md`](device-constants.md).
2. **Pairing visual:** triple tap -> `BT_intro` once -> looping `BT_waiting`
   while the speaker advertises itself. The loop stops on `DeviceConnected`
   or `PairingWindowClosed` (120 s), not on a fixed sleep inside `BT_intro`.
3. **A2DP:** connect a phone and start playback; the log should show `A2DP AAC
   SetConfiguration`, `A2DP transport acquired`, and `A2DP AAC PulseAudio
   stream opened`. A stable stream is about 43.2 packets/s with no
   `decode_errors` or underruns. If the source does not start playback,
   `TryAcquire` waits no more than 30 s and then frees the slot; a new
   `State=pending` can retry the start.
4. **Music and assistant:** start local music (or music from the phone), make a
   long press, and wait for the answer or error. The local queue must be
   restored with `Pause` -> `Play` only if it was playing before the trigger;
   AVRCP music is restored by a separate `AssistantResume`. See
   [`assistant.md`](assistant.md).
5. **Boot and rollback:** several reboots in a row, then uninstall -> reboot;
   the stock `system.pa` and `S97voice-agent.sh` must come back. See
   [`deployment.md`](deployment.md).
6. **Input loss:** on the speaker, the driver can be unbound without physically
   disconnecting anything:

   ```sh
   echo 1-0038 > /sys/bus/i2c/drivers/hy46xx_ts/unbind   # touchpad
   echo gpio-keys > /sys/bus/platform/drivers/gpio-keys/unbind  # microphone
   ```

   After each `unbind` the log should show `input device lost` ->
   `stopping touch readers generation=N` without a 2 s pause, and the number
   of `touch-reader`/`mic-reader`/`touch-bridge` threads in `/proc/<pid>/task`
   must not exceed one each. Rebinding the driver (`.../bind`) alone does not
   trigger a rescan: another input loss or a daemon restart is needed to pick
   the device up again. Gestures and the microphone toggle are not duplicated
   after the driver returns.

## 4. Known gaps

- No E2E assistant test with live HTTP requests; only parsers, VAD/WAV,
  history, and the restoration policy are checked.
- Fixture-based integration tests can silently skip a case if the file is
  missing. A green run does not prove all stock assets are present.
- No automated test of the whole daemon + BlueZ + PulseAudio chain on the
  target platform.

The rest of the technical debt and priorities are described in
[`limitations.md`](limitations.md).
The full list of commands and exit codes is in [`cli.md`](cli.md).
