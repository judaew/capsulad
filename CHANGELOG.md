# Changelog

## 1.1.0 - Unreleased

### Breaking changes

- Config file keys now use lowercase names without the `CAPSULA_` prefix (for example, `tap_ms`, `led_dry`). Environment overrides remain uppercase `CAPSULA_*` and are limited to `CAPSULA_CONFIG_FILE`, `CAPSULA_LOG`, `CAPSULA_GAMMA`, `CAPSULA_BT_AUTO_POWER`, and `CAPSULA_LED_DRY`.

### Added

- `docs/api.md`: stable in-crate `Capsula`, `EventBus`, `GestureRouter`,
  `GestureSource`, `VolumeController`, `VolumeApi`, `BtHandle`, `BtCommand`
  split, `MusicHandle`, `PcmSource`, `LedOwner`, `mus_volume`/`sys_volume`,
  `capbt`, `no custom IPC`, no `Extension`, no external semver v1.1.0 goal;
  docs revisions `1.1.0`; `AirplayEvent`/`AirplayService` re-export.
- `AssistantContext::from_capsula`: build assistant context from `Capsula`
  stack handles; no `Extension`; no custom IPC.
- `daemon::Capsula` aggregate stack handles + `daemon::EventBus`
  `tokio::sync::broadcast`; `DaemonEvent` fan-out; `Orchestrator::capsula`;
  `Orchestrator` re-exported; no custom IPC; no mandatory `Extension`.
- `BtCommand` split into stable public commands + `pub(crate)`
  `BtInternalCommand`; internal A2DP lifecycle, shutdown and assistant
  primitives no longer public `BtCommand` variants.
- `BluezService::spawn` returns `BtHandle`; no raw `mpsc` + manual spawn;
  `BluezService::new` is `pub(crate)`; no custom IPC.
- `BtHandle::send`/`try_send` use `String` errors; no raw `SendError` leak.
- `audio::PcmSource`: streaming source boundary returning interleaved s16le
  `PcmChunk`s, `spec`, `next_chunk`, `Ok(None)` EOF; `Decoder` implements it;
  no local resampling; no custom IPC.
- `bluetooth::BtHandle`: cloneable command handle, `send`, `try_send`,
  `pairing_on/off`, `media`, `set_volume`, `try_set_volume`,
  `assistant_pause/resume`, `shutdown`; orchestrator, `AssistantContext`, and
  `VolumeController` no longer expose raw `mpsc::Sender<BtCommand>`; no custom IPC.
- `daemon::VolumeController` extracted from orchestrator; `mus_volume`,
  `sys_volume`, `master`, `VolumeApi`, `VolumeSource`, BT/AVRCP + AirPlay/AP1
  routing and persistence policy in one public unit; no custom IPC.
- `touch::GestureSource`: in-crate `tokio::sync::broadcast` fan-out for
  `Gesture`, `subscribe`, `emit`, `inject`, `feed_raw`/`feed_raw_events`;
  daemon touch bridge publishes gestures too; no custom IPC.
- `daemon::GestureRouter` + `GesturePattern` + `GestureEffects` policy layer
  above `touch`; current default gesture mapping is extracted without changing
  behavior; `MultiTap` and vertical swipes are hookable no-ops.
- `led::LedOwner` is now a non-closed `struct` with `OwnerId`, `LedPriority`,
  `custom`, `named`, `with_priority`, and built-in convenience owners; `led`
  does not need edits for new owners.
- `audio::VolumeApi` / `audio::PulseVolume` encapsulate `master` sink volume;
  current `pactl` backend is internal, `no custom IPC`, callers do not spawn it.
- `audio::VolumeSource` records local/BT/AirPlay/Cast source policy.
- `player::MusicHandle` cloneable command + status handle; no raw `SyncSender`
  `command_sender`; `player::MusicStatusProbe` is re-exported.
- `mus_volume` can be persisted for local playback in
  `/data/capsula/config/mus_volume`; BT/AVRCP and AirPlay/AP1 source volume are
  not persisted; `sys_volume` remains independent.
- Local `marusia` wake word backend using operator-supplied `kws.onnx` and `kws_state.npz`.

### Changed

- `marusia` is the default wake word backend and wake word detection is enabled by default.
- `assistant_wakeword_vad_rms` gates both wake word backends.
- Assistant VAD needs 4 consecutive frames above the open threshold (80 ms), so a single knock or a cup clink no longer starts a capture.
- A short burst during trailing silence needs 3 consecutive frames (60 ms) to reset the close timer, so a knock no longer delays the end of an utterance.
- `assistant_min_listen_ms` now counts from the first detected speech instead of the trigger; default 6000 -> 1500 ms. Waiting for speech is still bounded by `assistant_speech_timeout_ms` (6000 ms), and trailing silence by `assistant_silence_ms` (2500 ms, unchanged).
- `assistant_silence_ms` is validated in the 200..10000 ms range.
