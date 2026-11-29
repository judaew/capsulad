# Changelog

## 1.1.0 - Unreleased

### Breaking changes

- Config file keys now use lowercase names without the `CAPSULA_` prefix (for example, `tap_ms`, `led_dry`). Environment overrides remain uppercase `CAPSULA_*` and are limited to `CAPSULA_CONFIG_FILE`, `CAPSULA_LOG`, `CAPSULA_GAMMA`, `CAPSULA_BT_AUTO_POWER`, and `CAPSULA_LED_DRY`.

### Added

- Local `marusia` wake word backend using operator-supplied `kws.onnx` and `kws_state.npz`.

### Changed

- `marusia` is the default wake word backend and wake word detection is enabled by default.
- `assistant_wakeword_vad_rms` gates both wake word backends.
- Assistant VAD needs 4 consecutive frames above the open threshold (80 ms), so a single knock or a cup clink no longer starts a capture.
- A short burst during trailing silence needs 3 consecutive frames (60 ms) to reset the close timer, so a knock no longer delays the end of an utterance.
- `assistant_min_listen_ms` now counts from the first detected speech instead of the trigger; default 6000 -> 1500 ms. Waiting for speech is still bounded by `assistant_speech_timeout_ms` (6000 ms), and trailing silence by `assistant_silence_ms` (2500 ms, unchanged).
- `assistant_silence_ms` is validated in the 200..10000 ms range.
