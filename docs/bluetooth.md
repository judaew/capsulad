---
revision: capsulad 1.1.0
---

# Bluetooth

This document describes the capsulad Bluetooth stack: interaction with BlueZ,
the custom A2DP AAC Sink implementation, audio transfer through PulseAudio,
AVRCP, and device control.

## 1. Architecture

The daemon uses BlueZ to manage Bluetooth devices and implements its own A2DP
AAC Sink.

Division of responsibility:

- BlueZ: Bluetooth connections, profiles, and the D-Bus API.
- capsulad: A2DP negotiation, RTP reception, AAC decoding, and AVRCP handling.
- PulseAudio: playback of decoded audio.

The A2DP audio transport is handled directly by the daemon. PulseAudio does
not use its own Bluetooth A2DP Sink.

## 2. A2DP AAC Sink

### 2.1. Why AAC instead of SBC

AAC-LC was chosen for the A2DP Sink over the standard SBC/SBC-XQ. Reasons:

- Sound quality. AAC provides better perceived quality at comparable bitrate,
  which is especially useful for streaming;
- Compatibility. AAC is better supported by many modern smartphones and
  other Bluetooth devices;
- Stability. During testing with SBC, playback stuttered when devices other
  than the speaker, such as a keyboard, were connected at the same time. This
  problem does not occur with the custom AAC Sink.

The last point reflects testing on A2DP (the speaker uses Bluetooth 5.0).
Behaviour with LE Audio, introduced in Bluetooth 5.2, is unknown.

### 2.2. Configuration negotiation

The daemon registers a MediaEndpoint1 at `/org/capsula/A2dpAacSink`.

The endpoint advertises AAC-LC with the following parameters:

- `object_type = 0x40 | 0x80`;
- sample rate: 44.1 or 48 kHz;
- channels: mono or stereo;
- VBR with an explicit maximum peak bit rate of 240 kbit/s by default.

The bit rate is a 23-bit field in bits per second; `0` means the rate is
unknown. Apple's Bluetooth accessory guidelines likewise give a concrete AAC
bit rate for iOS devices (264630 bps) instead of leaving the field at `0`.

| Key                                 | Purpose                                      |
|-------------------------------------|----------------------------------------------|
| `a2dp_aac_max_bitrate_kbps` | Maximum AAC bit rate in kbps (`0` = unknown) |

The key is config-file only: an environment variable with the same name is
not read.

Endpoint capabilities are intersected with the source capabilities:

1. `SelectConfiguration` returns a common configuration, capped at our
   configured bit rate when the source advertises a higher one.
2. `SetConfiguration` initiates acquisition of the audio transport through
   `TryAcquire`.

### 2.3. Acquiring the audio transport

After `SetConfiguration` the daemon starts the `TryAcquire` procedure:

- polling every 25 ms first;
- then every 250 ms;
- total wait time no more than 30 s.

The daemon does not send `Stop` before acquisition: that would interrupt the
source stream and determine subsequent restoration. It only waits until BlueZ
moves the transport to the `pending` state.

After a timeout or a proxy construction error, the `BtInternalCommand::A2dpAcquireFailed`
frees the reserved slot; it is internal, not public `BtEvent`. If BlueZ reports a new `State=pending`, the daemon can
retry.

### 2.4. Reception and decoding

The worker reads RTP packets from the acquired file descriptor.

Stream processing:

1. Check the RTP version (version 2), packet sequence, and timestamp;
2. Assemble the raw `AudioMuxElement`;
3. Parse `StreamMuxConfig` and `PayloadLengthInfo`;
4. Decode Audio Units with symphonia-codec-aac.

AAC uses a raw `AudioMuxElement`: there is no separate one-byte media header.

### 2.5. Playback

Decoded s16le PCM is passed to a single buffered PulseAudio stream:

- stream name capsula-a2dp-aac;
- output device master;
- default buffer size 160 ms;
- prebuffer 80 ms;
- minimum request 40 ms.

Buffering parameters are set with configuration file keys:

| Key                          | Purpose                       |
|------------------------------|-------------------------------|
| `a2dp_pa_tlength_ms` | Total buffer length           |
| `a2dp_pa_prebuf_ms`  | Prebuffering size             |
| `a2dp_pa_minreq_ms`  | Minimum request size          |

They appear in `--dump-config`; environment variables with the same names are
no longer read.

### 2.6. Ducking while the assistant is running

Before the assistant answers, the daemon reads Status through AVRCP (to
remember the baseline) and sends `Pause` to the active AVRCP peer. After the
answer, `Play` is sent only if the state before the trigger was `playing`, or
if Status was unavailable but `Pause` was delivered.

At the same time, the A2DP worker is always switched to software ducking: it
keeps receiving and decoding the stream but writes zero samples to PulseAudio.
This preserves source synchronisation, and restoration no longer depends on
AVRCP being available. If `Pause` was not delivered, only the ducking needs to
be lifted after the answer.

The Bluetooth connection and A2DP transport are not interrupted. `Stop` is
not used: it would reset the track position.

## 3. AVRCP and volume

The device uses two independent volume levels:

- `mus_volume` for music; local `mus_volume` is persisted, BT/AVRCP and
  AirPlay source volume are not persisted;
- `sys_volume` for system sounds. TTS uses `assistant_sink`.

See section 3 in [device-constants.md](device-constants.md).

Bluetooth and AVRCP work with `mus_volume`. `sys_volume` is independent of
Bluetooth control. BT/AVRCP source volume is not persisted; local
`mus_volume` is persisted only when no BT/AP1 source is authoritative.

During A2DP setup the daemon reads `MediaTransport1.Volume` once and publishes
the corresponding `BtEvent::VolumeChanged`. The orchestrator updates
`mus_volume` and PulseAudio. This initial synchronisation matters because
`VolumeChanged` events arrive only when the source changes volume. If the
property is unavailable, the current local value is kept.

Touch panel rotation and AVRCP commands change `mus_volume`, not `sys_volume`.
Local `mus_volume` is persisted in `mus_volume`; BT/AVRCP and AirPlay source
volume are not. `VolumeController`, `VolumeApi`, `VolumeSource`. `master`,
`sys`, `mus`. no custom IPC.

## 4. Bluetooth device control

The D-Bus API is used to interact with BlueZ. `BluezService::spawn` returns
`BtHandle`; public `BtCommand` is `PairingOn`, `PairingOff`, `Media`,
`SetVolume`. `A2dp*`, `Shutdown`, `AssistantPause`, `AssistantResume` are
`BtInternalCommand` `pub(crate)`; no raw `mpsc`; no custom IPC. no `Extension`.

The capsulad capbt utility provides Bluetooth control commands (standalone
diagnostic; no custom IPC; no `BtHandle`; possible Agent1/A2DP conflict; can be
dropped gradually):

- device discovery;
- pairing;
- connecting and disconnecting;
- playback control through AVRCP.

### 4.1. Pairing

During `capsulad capbt pair` the utility temporarily registers its own BlueZ Agent1 at
`/org/capsula/cli-agent`.

After pairing, the utility tries to mark the device as trusted.

### 4.2. Device discovery

`capsulad capbt scan` powers on the Bluetooth adapter if it is off, starts discovery,
and stops discovery when the operation completes.

The full command list and arguments are in section 7 of [cli.md](cli.md).

## 5. PulseAudio configuration

PulseAudio deliberately does not load these modules:

- module-bluetooth-discover;
- module-bluez5-discover;
- module-bluetooth-policy;
- module-loopback.

Otherwise PulseAudio would create its own SBC endpoint and take over the
Bluetooth audio transport that capsulad is supposed to handle.

## 6. Related components

- [architecture.md](architecture.md) - overall daemon architecture.
- [cli.md](cli.md) - capsulad capbt commands and their arguments.
- [deployment.md](deployment.md) - configuration and startup of system
  services.
