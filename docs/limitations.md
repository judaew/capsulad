---
revision: capsulad 1.1.0
---

# Limitations and technical debt

This document separates the v1 boundaries, the deliberately limited scope of
the project, and the remaining technical debt with a plan for simplification.

## v1 boundaries (deliberate choices)

- Wake word is enabled by default but model files are supplied by the operator
  and never bundled or downloaded. A missing model disables only the wake word
  trigger; the assistant still works with `long_press`.
- Only A2DP AAC-LC is supported. SBC (XQ), aptX (HD), LADC, and OEM codecs are
  not implemented; the PulseAudio Bluetooth module (with SBC) and loopback
  are deliberately not loaded.
- AirPlay 1 (RAOP) is supported; AirPlay 2 is not implemented. The receiver
  uses `shairplay-rust` and its default mDNS stack, which may coexist with
  Avahi on the device but needs validation in real deployments.
- No OTA, no microservices, and no custom IPC: all logic lives in a single
  Rust crate. Stable **in-crate** `Capsula`, `EventBus`, stack APIs; no external
  semver v1.1.0 goal; no `Extension`. `docs/api.md`.
- RFID (I2C `0x5a`) and BH1730FVC support are not implemented.
- The six stock files in `tests/fixtures/device-data/` belong to the vendor
  and are intended only for local testing. The directory is not stored in the
  repo; it can be refreshed from the speaker with `deploy/pull-fixtures.sh`.
  The synthetic `generated.*` and `als*/` files are stored in the repo.
  `deploy/package.sh` excludes `device-data/` from the public source archive,
  so there is no need to remove it manually.

## Testing and packaging

- Integration tests that use fixtures print `fixture missing; skipping` and
  return; a green run does not guarantee the assets are present. `bluez_dbus`
  is likewise skipped without `dbus-daemon`.
- There is no E2E assistant test with live HTTP requests. Key parsing,
  history, WAV, VAD, wake word score logic, and music restoration logic are
  covered, but not the whole
  `trigger -> STT -> LLM -> TTS -> cleanup` chain on the device.
- The installer is not atomic and does not verify binary checksums.
- Boot regression testing across multiple reboots is done manually.

For details on the testing strategy see [`testing.md`](testing.md), and on
deployment see [`deployment.md`](deployment.md).

## Accepted behaviour that is not a bug

- **`capsulad --check`:** unavailable LEDs, input devices, or required assets
  are fatal, with code `1`. Missing assistant keys are informational and do
  not change the code. Code `2` means a configuration error. The installer
  stops on any non-zero code. See [`cli.md`](cli.md).
- **A2DP `TryAcquire`:** waiting is limited to 30 s. After a timeout the
  worker frees the reserved slot and waits for a new `State=pending` event;
  this is not an infinite loop, but it does not guarantee an immediate retry.
- **Local music:** `Pause` -> `Play` is performed only if the status probe
  recorded playback before the trigger. If the queue is unavailable or was
  already paused, nothing is restored, which avoids starting a track nobody
  requested.
- **Logging:** `CAPSULA_LOG` (then `RUST_LOG`) is read directly in
  `src/logging.rs` and is not a config-file key; it does not appear in
  `--dump-config`.
- **AVRCP restoration:** `BtInternalCommand::AssistantResume` deliberately bypasses the usual
  `AvrcpResult -> MusicCommand::Toggle` path so that the local queue is not
  started alongside Bluetooth music.
- **InputLost:** before another `discover()`, the previous supervisor
  receives `shutdown` and the generation counter is incremented. Events from
  the old generation (including a late `DeviceLost`) are discarded by the
  bridge to the daemon bus, so partial device loss does not create duplicate
  readers or start a rescan loop. Both readers (touch and mic) use `poll()`
  with a short timeout because a blocking `fetch_events()` could not see
  `shutdown`. There is no fixed 2 s delay.
- **Release archive:** `deploy/package.sh release` packs into `dist/` only
  files from `deploy/` and binaries from `BINARIES` under
  `aarch64-unknown-linux-gnu/release/`; other files in the release directory
  are not included.
- **`capsulad animctl`:** the 50 ms `SIG_CANCEL` poll in `Cmd::Play --led` is not an
  accidental delay. A signal handler can safely work only with an atomic
  flag; condvar/notify directly from the handler is not async-signal-safe.
