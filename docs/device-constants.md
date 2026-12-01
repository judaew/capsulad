---
revision: capsulad 1.1.0
---

# Device constants

This document lists the Capsula v14 (FW 44.90) hardware parameters confirmed
while exploring the device, along with the specifics used by this project.

The physical LED mapping and touch panel parameters are defined in code
(`src/led/mapping.rs`, `src/touch/`). Timing thresholds and geometry can be
configured with lowercase keys in `/data/capsula/config/capsulad.conf` (e.g. `tap_ms`, `led_dry`).
Only `CAPSULA_GAMMA`, `CAPSULA_BT_AUTO_POWER`, `CAPSULA_LED_DRY`, and the
service variable `CAPSULA_CONFIG_FILE` work as environment variables.

Parameters from the previous stack are not supported: unknown config keys
produce a warning and are ignored.

## 1. LED ring

### 1.1. Channels

sysfs exposes led1..led39 (numbered from 1):

| Controller            | Sysfs channels |
|-----------------------|----------------|
| IS31FL3236 (`2-003c`) | led1..led36    |
| AW2013 (`2-0045`)     | led37..led39   |

Physical channel N corresponds to led{N+1}; led0 does not exist.

### 1.2. RGB segments

Each triplet of physical channels [3k, 3k+1, 3k+2] forms an RGB segment.

Channel order:

- ring: G, R, B;
- top indicator: R, G, B.

The top indicator also uses one triplet of channels.

### 1.3. Ring position

Logical segment 0 corresponds to 12 o'clock. Subsequent segments are placed
clockwise. The physical first triplet (led1..led3) is at the 9 o'clock
position. Ring direction and offset are device constants in code; they are not
meant to be switched through configuration.

### 1.4. Gamma correction

Gamma 2.2 correction is applied in `LedMap::physical_bytes()` for normal
control and the progress indicator.

`CAPSULA_GAMMA=1` disables gamma correction. This is one of the few env
overrides kept deliberately; the same key can also be set in the config file.

## 2. Touch panel and microphone

### 2.1. Rotation direction

Coordinates are transformed before processing: X/Y are swapped and Y is
inverted, then the result is normalised.

In the y-down coordinate system, a positive angular change corresponds to
clockwise (CW) rotation and increasing volume. touchctl labels this direction
as `dir=cw`.

### 2.2. Microphone

gpio-keys uses `SW_MICROPHONE_INSERT` (`0x04`):

- 1: on;
- 0: off.

### 2.3. Touch handling

The hy46xx controller can generate multiple micro-contacts for one gesture:
6-23 events with different `ABS_MT_TRACKING_ID` values and gaps of 8-148 ms.

`SessionTracker` merges them into one session when the gaps and movements do
not exceed `JOIN_MS` and `JOIN_MAX_JUMP`. While `BTN_TOUCH` confirms the press,
a gap up to `PRESSED_GAP_LIMIT_MS` does not break the session.

### 2.4. Timing thresholds

| Parameter               | Value  | Purpose                                               |
|-------------------------|--------:|-------------------------------------------------------|
| `JOIN_MS`               | 160 ms | Maximum gap between micro-contacts                    |
| `PRESSED_GAP_LIMIT_MS`  | 4000 ms | Allowed gap while the finger is held down             |
| `TAP_REPEAT_GAP_MS`     | 100 ms | Minimum gap between release and the next press        |
| `tap_noise_ms`          | 5 ms   | Rejection of too-short contacts                       |
| `tap_ms`                | 350 ms | Maximum duration of a normal tap                      |
| `long_ms`               | 700 ms | Long press threshold                                  |
| `double_ms`             | 700 ms | Time to wait for the next tap in a session            |
| `volume_update_ms`      | 50 ms  | Volume update interval                                |
| `volume_led_off_ms`     | 2000 ms | Delay before turning off the LED after rotation      |
| `pairing_timeout`       | 120 s  | Duration of pairing mode                              |

`JOIN_MS`, `PRESSED_GAP_LIMIT_MS`, and `TAP_REPEAT_GAP_MS` are defined in code.
The other parameters can be changed in the configuration file:

- `tap_noise_ms`
- `tap_ms`
- `long_ms`
- `double_ms`
- `volume_update_ms`
- `volume_led_off_ms`
- `pairing_timeout`

Environment variables with the same names no longer apply to these values.

### 2.5. Gesture geometry

The touch panel radius is R = 275 px (diameter ~5.5 cm).

#### 2.5.1. Center zone

The inner zone is r < 0.36 R (about 99 px). If any point of the session except
the first one falls into this zone, rotation is not recognized.

#### 2.5.2. Rotate

Rotation is recognized only on the outer ring: r >= 0.36 R.

- minimum monotonic arc to start rotation is 90 deg;
- analysis step is 15 deg;
- at least 70% of steps must be in the same direction;
- steps over 60 deg and movements under 0.5 deg are ignored;
- at least 3 points are required for recognition.

`rot_min_deg`, `rot_step_deg`, and
`volume_deg_per_percent` are set in the config.

For volume control, a full 720 deg turn corresponds to 100% of `mus_volume`,
i.e. 7.2 deg per 1%.

#### 2.5.3. Swipe

A movement from one edge of the panel to the opposite edge is recognized.
The start and end points must be near opposite edges: no farther than 137.5
px from the respective edge along the direction of movement, and on opposite
sides of the center.

The minimum chord length is 200 px (about 2 cm). This threshold exceeds
`swipe_pct` (30% of the radius, 82.5 px) and `swipe_min_px` (15 px), so it
effectively defines the minimum swipe length. A short straight movement
through the center is not recognized as a swipe.

#### 2.5.4. Tap

Rules:

- duration at most `tap_ms`;
- chord at most 60 px;
- total path at most 200 px;
- at least one point must fall into the center zone.

Real taps can last only 8-9 ms. Contacts shorter than 5 ms are rejected as
noise; contacts of 8-10 ms on the rim are also rejected as leftovers after a
swipe.

#### 2.5.5. Long press

Rules:

- duration at least `long_ms`;
- net chord at most 60 px.

The event is recognized only after the next frame with coordinates arrives
once the `long_ms` threshold has been reached.

Details on the center zone and long press limitations are in
[`limitations.md`](limitations.md).

#### 2.5.6. JSONL events

Supported events: `tap`, `double_tap`, `triple_tap`, `multi_tap`, `swipe`,
`rotate`, `long_press`, and `mic`.

A `rotate` event contains the fields phase, dir, delta, and total. A `mic`
event carries the on or off state.

## 3. Volume, animations, sounds

### 3.1. Volume

The device uses two independent volume levels:

- `sys_volume` for system sounds. Stored in
  `/data/capsula/config/sys_volume`, default value 40. The file can be edited
  by hand; its contents are reread before every sound playback.
- `mus_volume` for music; local `mus_volume` is persisted in
  `/data/capsula/config/mus_volume`. During Bluetooth or AirPlay/AP1 the
  source volume is synchronised; those source volumes are not persisted.
  Cast or other memory-only sources are not persisted. `sys_volume` is
  independent. TTS uses `assistant_sink`.

Gestures and AVRCP change `mus_volume`, but not `sys_volume`.

### 3.2. Sound effects

- `13_volume_touch.flac` (~247 ms) plays at every 10% volume boundary: 10%,
  20%, 30%, and so on.
- At the start of rotation the current volume is recorded as the starting
  point. For example, if rotation starts at 43%, the first sound plays at 50%.
- SoundsLane limits playback to one sound per 280 ms.

### 3.3. Animations

JSON animations support two timing schemes:

- seconds: absolute display time for each frame;
- duration: lengths of consecutive intervals.

The two schemes cannot be mixed in one file.

Every frame contains exactly 13 colours in #RRGGBB format.

Animations like volume.json have 360 frames and a seek map for volume levels
0-100. This is not sequential playback: a frame is selected by the current
volume value.

LEDs turn off automatically when an animation finishes.

### 3.4. Daemon resources

The daemon uses stock resources from `/usr/share/voice-agent`. A missing
required resource makes `capsulad --check` fail (code `1`): the daemon would
not be able to play the corresponding indicator or sound.

Details on resource locations and checks are in
[architecture.md](architecture.md).

## 4. LED drivers

| Controller         | Connection             | Purpose                       |
|--------------------|------------------------|-------------------------------|
| IS31FL3236 (ISSI)  | I2C `0x3c`, reset GPIO | 36 LED ring channels          |
| AW2013 (Awinic)    | I2C `0x45`             | 3 top indicator channels      |

The sysfs channel mapping is described in section 1 of this file.

## 5. Ambient light sensor

### BH1750 (`0x23`)

The sensor works through the bh1750 driver and the IIO interface. The node is
identified by the `name = bh1750` attribute, not by its `iio:deviceN` number.

Main attributes:

| Attribute                         | Value / Purpose                 |
|-----------------------------------|---------------------------------|
| `in_illuminance_raw`              | Raw value                       |
| `in_illuminance_scale`            | Conversion factor 0.833333      |
| `in_illuminance_integration_time` | Integration time 0.120060       |

Illuminance in lux: lux = raw * scale.

`ledctl light` is intended for diagnostics only. The daemon does not adjust
LED brightness based on ambient light.

### BH1730FVC (`0x29`)

The node is present in the Device Tree, but there is no kernel driver. Sensor
support is not implemented. See
[hardware-unknowns.md](hardware-unknowns.md).
