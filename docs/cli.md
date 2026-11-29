---
revision: capsulad 1.0.1
---

# CLI reference

The project ships a single multicall binary, `capsulad`, installed in
`/usr/bin`. By default it runs the daemon; diagnostic tools are available as
subcommands: `capsulad ledctl`, `capsulad animctl`, `capsulad touchctl`,
`capsulad capplay`, and `capsulad capbt`.

The tools work independently of the daemon and access system interfaces
directly: sysfs, evdev, PulseAudio, and D-Bus. No Unix-socket IPC between
processes is used, in line with the project architecture. The RFID I2C
peripheral (`0x5a`) is not used by this project.

All tools are built on clap:

- `-h` / `--help` prints help;
- an argument parsing error exits with code 2.

Configuration is loaded in this order: defaults ->
`/data/capsula/config/capsulad.conf` -> a small whitelist of environment
variables. See section 6 of [`architecture.md`](architecture.md).

The log filter is configured separately: `CAPSULA_LOG` takes precedence over
`RUST_LOG`. If neither variable is set, the default levels apply:

| Command(s)                              | Level |
|-----------------------------------------|-------|
| `capsulad` (daemon), `capsulad ledctl`  | info  |
| other subcommands                       | warn  |

The environment variables still in effect: `CAPSULA_CONFIG_FILE` (path to the
active config), `CAPSULA_LOG` (log level), `CAPSULA_GAMMA`,
`CAPSULA_BT_AUTO_POWER`, and `CAPSULA_LED_DRY`. All other settings are
config-file only. `CAPSULA_CONFIG_FILE` and `CAPSULA_LOG` are not config keys
and do not appear in `--dump-config`.

## 1. Exit codes

| Code | Meaning                                                                                             |
|-----:|-----------------------------------------------------------------------------------------------------|
|    0 | Success, including `capsulad --check` and `capsulad capplay --list-formats`.                                  |
|    1 | Runtime error: a subsystem failure in `--check`, daemon or utility initialisation/runtime failure.   |
|    2 | Usage error: clap parse error, invalid config, invocation without required arguments.               |
|    3 | capsulad touchctl: hy46 panel not found in live mode.                                                        |
|  130 | Interrupted by SIGINT in capsulad ledctl and capsulad touchctl (128 + SIGINT).                                        |

Additional code 2 cases:

- all CLI tools: config load or semantic validation error;
- capsulad capplay: invocation without a file, `--stdin`, or `--list-formats`.

Errors while playing a file or reading `--stdin` in capsulad capplay fall under code 1.
`--list-formats` exits successfully with code 0.

### 1.1. Config error handling

All utilities exit with code 2 if `Config::load()` returns an error. Invalid
individual parameter values may only produce warnings and leave the default
value; it is the final semantic validation that fails. No tool silently falls
back to defaults now.

## 2. `capsulad`

capsulad does not daemonise itself: the daemon runs in the foreground and the
init script starts it as a background process. There is no `--foreground`
flag.

| Flag            | Purpose                                                                                                         |
|-----------------|-----------------------------------------------------------------------------------------------------------------|
| `--check`       | Probe subsystem state and resource availability, print a report, and exit.                                       |
| `--dump-config` | Print all config keys and their effective values after applying the file and the env whitelist. Assistant secrets are not printed. |
| `--version`     | Print the current version; does not require configuration.                                                       |

```console
$ capsulad --help
Capsula local control daemon

Usage: capsulad [OPTIONS]

Options:
      --check        Probe subsystems and exit
      --dump-config  Print the effective configuration and exit
      --version      Print version
  -h, --help         Print help
```

### What `--check` prints

The check covers:

- led: backend availability and description;
- animations: number of stock JSON animations loaded;
- sounds: presence of all sounds used by the application;
- touch and mic: availability of input devices with paths and names;
- voice assistant: informational only - key presence, selected models, and
  request duration; secrets are not printed;
- wake word: informational only - disabled by config, ready with the selected
  classifier and model directory, or unavailable if the model files fail to
  load;
- {sys,mus}_volume: current volume.

Unavailable LEDs, input devices, or any required asset (animation or sound)
are fatal: `--check` prints the reason and exits with code 1. Missing
assistant keys are informational: the rest of the speaker's functions work and
the check exits with code 0. The RFID/I2C `0x5a` interface does not take part
in the check because this project does not use it.

The installer calls `capsulad --check` as a hard prerequisite. See
[`deployment.md`](deployment.md) for startup details.

## 3. `capsulad ledctl`

A utility for controlling and diagnosing LEDs and the ambient light sensor.

```sh
capsulad ledctl <command> [args]
```

| Command                                               | Purpose                                                                                                       |
|-------------------------------------------------------|---------------------------------------------------------------------------------------------------------------|
| status [--json]                                       | Show LED backend state, dry-run, and gamma. Without `--json` a sysfs path is added; `--json` prints only backend/dry_run/gamma_disabled/map. |
| off                                                   | Turn off all LEDs.                                                                                             |
| channel <0..38> <0..255>                              | Write a value to a physical channel without logical mapping or gamma correction.                               |
| ring <color>                                          | Set the color of the whole ring.                                                                              |
| segment <0..11> <color>                               | Set the color of one ring segment.                                                                            |
| top <color>                                           | Set the color of the top indicator.                                                                           |
| all <color>                                           | Set one color for all LEDs.                                                                                   |
| progress <0..100> [color]                             | Show a progress indicator (white by default).                                                                 |
| test                                                  | Run a sequential test of physical channels and a logical RGB test.                                            |
| light [--raw] [--watch[=MS]] [--device PATH] [--json] | Read the BH1750 ambient light sensor.                                                                         |

Colors are given as RRGGBB or #RRGGBB.

For `light`:

- `--raw` prints the raw sensor value, `--json` prints the result as JSON; these
  options are mutually exclusive.
- `--watch` enables periodic polling (1000 ms by default). A value of 0 is not
  allowed.
- `--device PATH` sets the IIO device directory instead of automatically
  finding a BH1750.

Examples:

```sh
capsulad ledctl status --json
capsulad ledctl off
capsulad ledctl channel 0 128
capsulad ledctl ring ff0000
capsulad ledctl segment 3 '#336699'
capsulad ledctl top ffffff
capsulad ledctl all 102030
capsulad ledctl progress 65 '#00ff88'
capsulad ledctl test
capsulad ledctl light
capsulad ledctl light --raw
capsulad ledctl light --watch=250 --json
capsulad ledctl light --device /sys/bus/i2c/devices/2-0023/iio:device0
```

## 4. `capsulad animctl`

A utility for inspecting and playing stock LED animations. Without `--led` an
animation is not shown physically, only as JSON Lines output (a single JSON
array for `list --json`).

| Command                      | Purpose                                                                               |
|------------------------------|---------------------------------------------------------------------------------------|
| list [--json]                | List *.json files in <asset_dir>/led.                                                 |
| info <file>                  | Animation information: name, frame count, and duration.                               |
| seek [--led] <file> <pct>    | Frame by percentage of duration (0..100). With `--led`, show it on the ring.            |
| frame [--led] <file> <index> | Frame by index (from 0). With `--led`, show it on the ring.                            |
| play [--led] [--loop] <file> | Play an animation: print frames or show them on the LEDs. `--loop` repeats playback.    |

Names without a path (`volume`, `volume.json`, `BT_waiting`) are checked
relative to the current directory first (handy for fixtures), then looked up
in `<asset_dir>/led`, adding `.json` when the extension is omitted. Paths
containing `/` are used as-is. When playback with `--led` finishes or is
cancelled, the ring turns off.

**Important:** `--led` controls LEDs directly, without owner arbitration. Do
not run such commands in parallel with capsulad, or they may interrupt each
other's animations. For checks without writing to sysfs, the diagnostic
variable `CAPSULA_LED_DRY=1` remains: `Leds` uses a dry-run sink and prints
frames without changing the lighting. This variable is deliberately kept in
the env whitelist.

Examples:

```sh
capsulad animctl list
capsulad animctl list --json
capsulad animctl info BT_waiting
capsulad animctl seek volume 50
capsulad animctl frame BT_waiting 0 --led
capsulad animctl play BT_intro --led
capsulad animctl play BT_waiting --led --loop
capsulad animctl play /usr/share/voice-agent/led/settings_enter.json --led
```

## 5. `capsulad touchctl`

A utility for diagnosing the touch panel and microphone toggle. By default it
prints events in the same JSONL format the orchestrator uses.

| Flag           | Purpose                                                  |
|----------------|----------------------------------------------------------|
| --human        | Human-readable output instead of JSONL.                  |
| --count <n>    | Exit after receiving n events.                           |
| --debug        | Show device discovery results and raw X/Y coordinates.   |
| --mic-only     | Listen only to gpio microphone events. Not used with `--file`. |
| --file <path>  | Replay input_event records from a file (24 B little-endian records). |

In live mode the utility looks for the hy46xx touch panel and the microphone,
then waits for events. A 600 s timeout applies to waiting for each next event,
not to the whole session. If the panel is not found, the utility exits with
code 3.

In `--file` mode the utility processes records until the queue is drained and
then exits.

Examples:

```sh
capsulad touchctl --debug
capsulad touchctl --human --count 20
capsulad touchctl --mic-only --count 5
capsulad touchctl --file capture.bin
capsulad touchctl --file capture.bin --debug --human
```

## 6. `capsulad capplay`

A standalone player for checking the Symphonia -> PulseAudio audio chain
without starting the daemon.

| Argument       | Purpose                                                                |
|----------------|------------------------------------------------------------------------|
| [file]         | Decode and play an audio file.                                         |
| --stdin        | Read raw interleaved s16le PCM from standard input.                    |
| --rate <Hz>    | Sample rate for --stdin (48000 by default).                            |
| --channels <n> | Number of channels for --stdin (2 by default).                         |
| --list-formats | Print supported containers and codecs, plus the libpulse-simple path.  |

Supported formats: FLAC, MP3, Ogg Vorbis, Ogg Opus (via symphonia-opus),
WAV/PCM, M4A/AAC-LC, and ALAC.

Without a file, `--stdin`, or `--list-formats`, the program prints a hint and
exits with code 2.

Examples:

```sh
capsulad capplay --list-formats
capsulad capplay /usr/share/voice-agent/13_volume_touch.flac
cat raw.pcm | capsulad capplay --stdin --rate 48000 --channels 2
```

## 7. `capsulad capbt`

A utility for one-shot operations with BlueZ over the system D-Bus.

```sh
capsulad capbt [--json] <command> [args]
```

The global `--json` flag is supported by the list and status commands and may
appear before or after the subcommand.

| Command                           | Purpose                                                                        |
|-----------------------------------|--------------------------------------------------------------------------------|
| list                              | Print known devices and their states: paired, trusted, connected, media.       |
| status                            | Show adapter state and device list.                                            |
| on / off                          | Power the adapter on/off. Power-off is explicit.                               |
| discoverable on\|off              | Enable/disable discoverable mode.                                              |
| scan <seconds>                    | Scan for up to 120 s, then print all known devices.                            |
| pair <MAC>                        | Pair through a temporary Agent1.                                               |
| trust <target>                    | Mark a device as trusted.                                                      |
| connect <target> / disconnect <target> | Connect/disconnect a device.                                             |
| play, pause, next, prev           | Send an AVRCP command to the active player. If no player exists, error code 1. |

For trust, connect, and disconnect the target can be a MAC address, a D-Bus
path, a name, or an alias. Name comparison is case-insensitive.

In `--json` mode only the device array is printed. Adapter state (powered,
pairable, discoverable) is available only in human-readable output.

Examples:

```sh
capsulad capbt list
capsulad capbt --json status
capsulad capbt on
capsulad capbt discoverable on
capsulad capbt scan 10
capsulad capbt pair AA:BB:CC:DD:EE:FF
capsulad capbt trust AA:BB:CC:DD:EE:FF
capsulad capbt connect AA:BB:CC:DD:EE:FF
capsulad capbt play
capsulad capbt next
capsulad capbt disconnect AA:BB:CC:DD:EE:FF
```

### 7.1. Command specifics

#### 7.1.1. `scan`

- If the adapter is off, the utility powers it on before scanning.
- After scanning it calls StopDiscovery.
- With the default `bt_auto_power=1` (config key; env override
  `CAPSULA_BT_AUTO_POWER`) the adapter stays powered on. With `0` the utility
  restores its previous state.

#### 7.1.2. `pair`

- The utility registers a temporary Agent1 at `/org/capsula/cli-agent`, pairs,
  then unregisters the agent and tries to set `Trusted=true`.
- A failure to set trust is ignored, so the device may remain untrusted after
  pairing. Its state can be checked with `capsulad capbt status`.
- If capsulad is running, its pairing-window policy also affects whether
  requests are accepted. For pairing from the speaker, a triple tap on the
  touch panel is recommended.
- The pairing policy and its limitations are described in
  [`architecture.md`](architecture.md) and
  [`limitations.md`](limitations.md).
