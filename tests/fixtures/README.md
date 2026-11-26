---
revision: capsulad 1.0.1
---

# Test fixtures

- `device-data/` - stock assets copied unchanged from the stock assets of the
  project owner's own Capsula device (`/usr/share/voice-agent/`). This
  directory is ignored by git and is refreshed with
  `deploy/pull-fixtures.sh [serial]`. The files used by tests are
  `13_volume_touch.flac`, `SPKR_27.opus`, `call_connected_070518_01.mp3`,
  `volume.json`, `BT_waiting.json`, and `pause_track.json`. They are property
  of VK; do not redistribute.
- `als/iio:device0`, `als/iio:device1`, `als-empty/iio:device0` - synthetic
  IIO sysfs trees for `src/led/als.rs` tests (BH1750 discovery, raw/scale,
  rejection of BH1730FVC).
- `generated.wav`, `generated.ogg`, `generated.m4a` - synthetic 1 s 440 Hz
  sine tones generated with ffmpeg (regenerate:
  `ffmpeg -f lavfi -i "sine=frequency=440:duration=1" ...`).

Only the synthetic `generated.*` and `als*/` fixtures are tracked in git and
shipped in the source archive. Missing `device-data/` fixtures make the
affected tests print `fixture missing; skipping` and pass without checking the
stock asset.
