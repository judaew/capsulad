---
revision: capsulad 1.1.0
---

# Internal API

`capsulad` stays a **single-process monolith**: one Rust crate, no
microservices, **no custom IPC**. The supported multicall binary entry point is
`capsulad::run`. Internally, stable stack
contracts are in-crate; external semver for a separate library is not a v1.1.0
goal. User basic device testing is not a substitute for the test suites below.

## Stacks below policy

The stacks recognize hardware/streams or expose hardware control. They do not
know `orchestrator`, `assistant`, or `Extension`.

| Stack | Public API | Notes |
|-------|------------|-------|
| `led` + `anim` | `Leds`, `FrameSink`, `SysfsSink`, `DryRunSink`, `LedManager`, `LedNotify`, `LedOwner`, `LedPriority`, `OwnerId`, `Animation`, `Frame`, `Schema`, `CancelToken`, `PlaybackEvent`, `parse_file`, `parse_json`, `play_sync`, `play_blocking`, `seek_index`, `FrameColors`, `Rgb`, `WHITE`, `LedMap`, `Gamma`, `PHYSICAL_CHANNELS`, `AmbientLight` | no custom IPC; `CAPSULA_LED_DRY`; `LedManager` re-exported under `capsulad::led`. |
| `touch` | `Gesture`, `GestureSource`, `GesturePattern`, `SessionTracker`, `TouchPipeline`, `TouchStreamEvent`, `MicSwitchEvent`, `MicState`, `MicTracker`, `RawEvent`, `Axes`, `GestureConfig`, `Direction`, `RotatePhase`, `RotateDir`, `discover`, `feed_raw_events`, `spawn_touch_reader`, `spawn_mic_reader`, `touch::testing` | recognition only; policy in `GestureRouter`; `MicSwitch` separate. |
| `bluetooth` | `BluezService`, `BluezService::spawn`, `BtHandle`, `BtCommand`, `BtEvent`, `Avrcp`, `AvrcpCommand`, `Adapter`, `Agent`, `PairingWindowState`, `AssistantPauseState`, `A2DP_SINK_UUID`, `PAIRING_CONNECT_GRACE`, `A2DP_ACQUIRE_TIMEOUT`, proxies | no raw `mpsc::Sender<BtCommand>`; no `capbt` IPC. |
| `audio` | `PulseSimple`, `PulseRecord`, `PulseBufferConfig`, `PcmSpec`, `PcmChunk`, `validate_spec`, `Decoder`, `decode_file`, `PcmSource`, `VolumeApi`, `PulseVolume`, `VolumeSource`, `AirplayEvent`, `AirplayService`, `PcmSource` | s16le, no local resampling; `PcmSource::spec`, `next_chunk`, `Ok(None)` EOF. |
| `player` | `SoundsLaneControl`, `SoundsLaneHandle`, `SoundRequest`, `SoundCommand`, `MusicLaneHandle`, `MusicHandle`, `MusicCommand`, `MusicStatus`, `MusicStatusProbe`, `MUSIC_EXTENSIONS`, `RadioHandle`, `RadioCommand`, `RadioChannel` | no raw `SyncSender`; no `yt_music` in-tree. |
| `config` | `Config`, `load_sys_volume`, `load_mus_volume`, `save_mus_volume`, `mus_volume_file`, `sys_volume_file`, `CAPSULA_*` whitelist | see below. |
| `error` | `CapError`, `CapResult` | no custom error leakage. |

`audio::PcmSource` currently has `impl PcmSource for Decoder`. It is not an
output trait and not a resampler. Raw PCM `capplay --stdin`, A2DP, AirPlay,
radio, `yt_music`, and local files remain separate source plumbing; no full
`AudioOutput` is introduced yet. `SoundsLane` uses `awsm_sink`; music/A2DP/
AirPlay use `master`; TTS uses `assistant_sink`.

## `LedOwner`

`LedOwner` is a non-closed `struct`, not a closed enum:

```rust
pub struct LedOwner { pub id: OwnerId, pub priority: LedPriority }
```

- `OwnerId = &'static str`.
- `LedPriority = u8`; **lower wins**.
- `LedOwner::new`, `custom`, `named`, `with_priority`, `priority`, `id`.
- built-ins `BtEvent`, `PairingIntro`, `Assistant`, `PairingWaiting`, `Volume`,
  `Gesture` are convenience labels.
- defaults `1/1/2/2/3/4`; custom owner id + priority needs no `led` edit.
- `LedOwner::Custom { ... }` is not the model; use `LedOwner::custom(...)`.
- `LedRequest` is not added. `LedNotify` is `non_exhaustive`.

## Gestures and `GestureRouter`

`touch::GestureSource`:

- `subscribe() -> tokio::sync::broadcast::Receiver<Gesture>`.
- `emit`, `inject`, `feed_raw`, `feed_raw_events`.
- own `TouchPipeline`; `RawEvent`, `Axes`, `GestureConfig`.
- no custom IPC; `Lagged` callers handle; no `MicSource`.
- `feed_raw_events`, `touch::testing`, `touchctl`, `restart_touch`, stale
  generation filtering remain.

`daemon::GestureRouter` maps gestures to `GestureEffects`, not `touch` policy:

- `GesturePattern`.
- `cancel_assistant_first`, `stop_radio`, `media`, `anim`, `pairing`,
  `trigger_assistant`, `rotate`, `noop`.
- `MediaEffect`, `AnimEffect`, `PairingEffect::CloseThenStart`, `RotateEffect`.
- `Tap`, `DoubleTap`, `TripleTap`, `MultiTap`, `Swipe`, `LongPress`, `Rotate`.
- `MultiTap` and vertical swipe are hookable no-ops in v1.
- `MicSwitchEvent` separate; `mic_on`/`mic_off`.
- currently **not** a full data-driven override table and no `Extension`.

## `Capsula` and `EventBus`

`daemon::Capsula<'a>` is an aggregate, not out-of-process IPC:

```rust
pub struct Capsula<'a> { ... }
```

Fields: `led_manager`, `leds`, `sounds`, `music`, `radio`, `bt`, `gestures`,
`volume`, `events`. `sounds` is `SoundsLaneControl`, `music` is `MusicHandle`,
`radio` is `Option<&RadioHandle>`, `bt` is `Option<BtHandle>`, `volume` is
`&VolumeController`. `Capsula` is not `'static`, not `Clone`, and has no raw
`mpsc`. `Orchestrator::capsula()`. `Orchestrator` is re-exported.

`daemon::EventBus` wraps `tokio::sync::broadcast<DaemonEvent>`:

- `subscribe`, `emit`, `receiver_count`, `new`, `with_capacity`, `Default`.
- `EVENT_BUS_CAPACITY=128`.
- `Capsula::subscribe`, `Capsula::emit`.
- `DaemonEvent` `non_exhaustive`, `Clone`.
- `DaemonEvent::Gesture/MicSwitch/Bluetooth/Airplay/Led/InputLost/WakeWord`.
- `AirplayEvent`, `AirplayService`, `LedNotify`, `BtEvent`, `MicSwitchEvent`
  re-exported; `AssistantPauseState`, `AvrcpCommand`, `Avrcp`, `BtCommand`.
- `DaemonEvent` also uses orchestrator `mpsc`; `EventBus` adds fan-out.
- no `Lagged` hiding, no `Capsula::AirplayEvent` leakage.
- **no `Extension` trait**. Extended functionality is a consumer using
  `Capsula`, handles, `subscribe`, `emit`. No custom IPC.

## `VolumeController`, `VolumeApi`, `VolumeSource`

`daemon::VolumeController`:

- `current`, `at_start`, `cumulative_deg`, `last_apply`, `last_sound_step`,
  `last_nonzero`, `volume_api`.
- `new`, `target`, `mark_sound_step`, `crossed_sound_step`, `reset_route`,
  `source`, `apply_volume`.
- route `BT connected -> BtCommand::SetVolume`; else `master`.
- no `sys_volume` mutation.

`audio::VolumeApi` / `audio::PulseVolume`:

- `set_master_pct`, `reset_route`, `new`, `Default`.
- `master` `0..100`; no shell; no custom IPC; no raw `pactl` caller.
- current backend `pactl set-sink-volume @DEFAULT_SINK@ N%`, hidden inside
  `audio`; `pa_context_set_sink_volume*` not required.
- `PulseSimple` output remains separate; no sink-volume introspection.

`audio::VolumeSource`: `Local`, `Gesture`, `Assistant`, `Bluetooth`,
`AirPlay`, `Cast`, `System`; `persists_mus_volume`.
`Cast`/other memory-only sources not persisted; no `cast_volume` field.

### Volume persistence

- `sys_volume`: `/data/capsula/config/sys_volume`, default `sys_volume_default`
  (40), `0..100`, corrupted -> default, re-read per UI sound, operator-owned,
  never changed by touch/AVRCP, separate `PcmChunk::apply_gain`, `awsm_sink`;
  TTS `assistant_sink`.
- `mus_volume`: `mus_volume_default` (40), `0..100`, in-memory mirror +
  `master`, persisted **local** `/data/capsula/config/mus_volume`; `load_mus_volume`,
  `save_mus_volume`, `mus_volume_file`; startup loads; `--dump-config`.
- **not persisted:** BT/AVRCP `MediaTransport1::Volume`, `BtCommand::SetVolume`,
  `BtEvent::VolumeChanged`, AirPlay/AP1 `VolumeDb`, source-owned remote volume,
  `Cast`, memory-only; `mus_volume` mirror is not source volume.
- `mus_volume` local persistence only when no BT/AP1 source authoritative;
  best-effort; `no custom IPC`.
- `VolumeSource::Assistant`, `Gesture`, `Local` are persisting sources;
`apply_volume` currently emits `Local` for local route; `sys` no. `Cast` no.
- AVRCP `0..127`, `pct_to_transport_volume`, `transport_volume_pct`, `0..100`;
  `Pause -> Play` restoration separate; no change here.

## Bluetooth

`BluezService::spawn(cfg, events, duck) -> BtHandle`.
`BluezService::new` `pub(crate)`. no raw `mpsc`, no manual `tokio::spawn`.

**Public `BtCommand`:** `PairingOn`, `PairingOff`, `Media`, `SetVolume`.
`non_exhaustive`.

**`pub(crate) BtInternalCommand`:** `AssistantPause`, `AssistantResume`,
`A2dpConfigured`, `A2dpCleared`, `A2dpAcquireFailed`, `Shutdown`.
**`pub(crate) BtServiceCommand`:** `Public`, `Internal`.

`BtHandle`: `send`, `try_send`, `pairing_on`, `pairing_off`, `media`,
`set_volume`, `try_set_volume`, `assistant_pause`, `assistant_resume`,
`shutdown`; cloneable; errors `String`; `new` `pub(crate)`. no custom IPC.
No `BtSnapshot` yet. `A2dp*` and `Shutdown` not public `BtCommand`.
`AssistantPauseState` still separate. A2DP `A2dpAcquireFailed` internal, not a
`BtEvent`.

`capbt` remains a standalone diagnostic process; no custom IPC; not a
`BtHandle`; can conflict with daemon `Agent1`/A2DP. In-daemon extensions use
`BluezService::spawn`, not `capbt`. Debug tools can be dropped gradually.

## Music, sounds, radio

`MusicLaneHandle` owner; `music_handle()`, `probe`, `send`, `shutdown`.
**`MusicHandle` cloneable:** `send`, `try_send`, `probe`, `status`, `playing`;
no raw `SyncSender`; no `command_sender`. `MusicStatusProbe::status`,
`playing`; `MusicStatus`. `MusicCommand` `non_exhaustive`.
`Pause -> Play`, `Stop`, `Toggle`, `Next`, `Prev`, `Rescan`, `Shutdown`;
`AssistantResume`, `AvrcpResult` policy above. No `yt_music`.
`SoundsLaneControl::play`, `clear`, `shutdown`, `SoundRequest`,
`SoundsLaneHandle::control`,
`SoundCommand`, `SND_*`, `sys_volume`; `SoundsLane`. `RadioHandle`,
`RadioCommand`, `RadioChannel`. `PcmSource` can serve pipe/music sources on
top; no `AudioOutput` yet.

## Assistant

`AssistantContext::from_capsula(...)` populates LED, sounds, `BtHandle`,
`MusicHandle`, `MusicStatusProbe` from `Capsula`; no raw `mpsc::Sender<BtCommand>`;
no `Extension`. `AssistantContext` remains `Clone`, `Assistant`-specific fields
remain; `bt_cmds`, `music_tx`, `music_status`, `sounds`, `led_manager` names
remain. `AssistantContext::actions_tx`. `AssistantContext` is not renamed
`Capsula`. `AssistantAction`; `orchestrator` still
`handle_assistant_action`; `AssistantAction` not moved. `AssistantPauseState`;
`BtInternalCommand::AssistantPause/Resume`. no custom IPC. no `Extension`.

`Assistant` is extended functionality on top; no `Extension` trait is required.

## `no custom IPC`, no microservices

no custom IPC. `pactl`, BlueZ D-Bus, PulseAudio, sysfs, evdev are existing
system boundaries, not new custom IPC. `capbt` standalone is diagnostic.
no microservices. no `Extension`. no `AudioOutput`. no `LedApi`. no `Capsula`
out-of-process. `no custom IPC`.

## Validation

`just` may not be installed in every environment. Prefer `just check`, `just
test`, `just test-suite`. Host `cargo fmt --all`, `cargo check`, `cargo
clippy --all-targets -- -D warnings`, `cargo test --all-targets`. Missing
`tests/fixtures/device-data`, `just fixtures`, `just model-pull`; wake-word
fixture skip; `bluez_dbus` needs `dbus-daemon`. `docs/limitations`.

Current safe verification used `cargo` directly because `just` is not
installed; tests passed with the four missing-fixture unit tests filtered.
User basic testing on device reported OK, not a full hardware regression.
