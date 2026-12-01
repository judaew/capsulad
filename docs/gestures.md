---
revision: capsulad 1.1.0
---

# Gestures

This document describes touch gesture recognition and the actions the daemon
performs in response. `touch` emits only events; `GestureSource` supports
`subscribe`, `emit`, `inject`, `feed_raw`; `GestureRouter` maps `Gesture` to
`GestureEffects`; `Orchestrator` applies. no custom IPC; no `Extension`.

## 1. Gesture recognition

`SessionTracker` merges micro-contacts into a single session:

- gap between contacts up to `JOIN_MS` (160 ms);
- maximum coordinate jump `JOIN_MAX_JUMP` (200 px);
- gap while the finger is held down up to 4000 ms.

Once the session ends, it is classified once: `rotate`, `swipe`, `long_press`,
or a series of taps.

See also section 2 in [device-constants.md](device-constants.md).

## 2. Actions

`GestureRouter` maps a recognized event to `GestureEffects`; `Orchestrator`
applies it. Default table:

| Event              | Action                                                                                                      |
|--------------------|--------------------------------------------------------------------------------------------------------------|
| Tap                | If the assistant is active, cancel it. Otherwise AVRCP Pause, local Pause, and the `pause_track` LED          |
| DoubleTap          | AVRCP Play, local Toggle, and the `start_track` LED                                                          |
| TripleTap          | One-shot `BT_intro`, then looping `BT_waiting` until connected or the pairing window ends (120 s)            |
| MultiTap           | no-op + hookable `GesturePattern::MultiTap`; no v1 behavior                                                                                               |
| Swipe right / left | Next / previous track: AVRCP first, then the local queue; `next_track` / `prev_track` LED                     |
| Swipe up / down    | no-op + hookable; no v1 behavior                                                                                                      |
| Rotate             | Volume control                                                                                               |
| LongPress          | Start the assistant, or a UI effect if no keys are available                                                  |
| MicState on / off  | `MicSwitchEvent`, `mic_on` / `mic_off` animation and corresponding sound; separate from `GestureRouter`                                                    |

Tap and DoubleTap have no sound effects. Swipes do not play a sound either.
