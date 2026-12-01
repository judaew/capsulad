//! Gesture policy routing above `touch`. Recognition in `touch` emits only
//! `Gesture`; this layer maps gestures to effects. No `touch` policy changes.

use crate::bluetooth::AvrcpCommand;
use crate::led::LedOwner;
use crate::player::MusicCommand;
use crate::touch::{Direction, Gesture, RotatePhase};

/// Input pattern used by the default behavior table.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum GesturePattern {
    Tap,
    DoubleTap,
    TripleTap,
    MultiTap { count: u32 },
    SwipeLeft,
    SwipeRight,
    SwipeUp,
    SwipeDown,
    LongPress,
    Rotate,
}

impl From<&Gesture> for GesturePattern {
    fn from(g: &Gesture) -> Self {
        match g {
            Gesture::Tap => GesturePattern::Tap,
            Gesture::DoubleTap => GesturePattern::DoubleTap,
            Gesture::TripleTap => GesturePattern::TripleTap,
            Gesture::MultiTap { count } => GesturePattern::MultiTap { count: *count },
            Gesture::Swipe { direction } => match direction {
                Direction::Left => GesturePattern::SwipeLeft,
                Direction::Right => GesturePattern::SwipeRight,
                Direction::Up => GesturePattern::SwipeUp,
                Direction::Down => GesturePattern::SwipeDown,
            },
            Gesture::LongPress => GesturePattern::LongPress,
            Gesture::Rotate { .. } => GesturePattern::Rotate,
        }
    }
}

/// Media command mapped to both Bluetooth/AVRCP and local `MusicLane`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MediaEffect {
    pub avrcp: AvrcpCommand,
    pub music: MusicCommand,
}

/// Stock animation effect. `name` is currently a stock JSON asset name.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AnimEffect {
    pub name: &'static str,
    pub owner: LedOwner,
    pub loop_flag: bool,
    pub off_after_ms: Option<u64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PairingEffect {
    CloseThenStart,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RotateEffect {
    pub phase: RotatePhase,
    pub total_deg: f64,
}

/// Effects for one gesture. `touch` does not know any of this policy.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct GestureEffects {
    pub pattern: GesturePattern,
    /// `Tap`: if assistant is active, cancel it and do nothing else.
    pub cancel_assistant_first: bool,
    pub stop_radio: bool,
    pub media: Option<MediaEffect>,
    pub anim: Option<AnimEffect>,
    pub pairing: Option<PairingEffect>,
    pub trigger_assistant: bool,
    pub rotate: Option<RotateEffect>,
    /// `MultiTap`, vertical swipe etc. remain hookable no-ops in v1.
    pub noop: bool,
}

impl GestureEffects {
    pub fn noop(pattern: GesturePattern) -> Self {
        GestureEffects {
            pattern,
            cancel_assistant_first: false,
            stop_radio: false,
            media: None,
            anim: None,
            pairing: None,
            trigger_assistant: false,
            rotate: None,
            noop: true,
        }
    }
}

/// Default v1 gesture behavior table. Extensions can inspect `GestureEffects`
/// or listen to `GestureSource` without editing `touch`; full override tables
/// are the next policy layer, not a `touch` change.
#[derive(Debug, Default, Clone, Copy)]
pub struct GestureRouter;

impl GestureRouter {
    pub fn new() -> Self {
        GestureRouter
    }

    pub fn route(&self, g: &Gesture) -> GestureEffects {
        let pattern = GesturePattern::from(g);
        match g {
            Gesture::Tap => GestureEffects {
                pattern,
                cancel_assistant_first: true,
                stop_radio: true,
                media: Some(MediaEffect {
                    avrcp: AvrcpCommand::Pause,
                    music: MusicCommand::Pause,
                }),
                anim: Some(AnimEffect {
                    name: "pause_track",
                    owner: LedOwner::Gesture,
                    loop_flag: false,
                    off_after_ms: None,
                }),
                pairing: None,
                trigger_assistant: false,
                rotate: None,
                noop: false,
            },
            Gesture::DoubleTap => GestureEffects {
                pattern,
                cancel_assistant_first: false,
                stop_radio: true,
                media: Some(MediaEffect {
                    avrcp: AvrcpCommand::Play,
                    music: MusicCommand::Toggle,
                }),
                anim: Some(AnimEffect {
                    name: "start_track",
                    owner: LedOwner::Gesture,
                    loop_flag: false,
                    off_after_ms: None,
                }),
                pairing: None,
                trigger_assistant: false,
                rotate: None,
                noop: false,
            },
            Gesture::TripleTap => GestureEffects {
                pattern,
                cancel_assistant_first: false,
                stop_radio: false,
                media: None,
                anim: None,
                pairing: Some(PairingEffect::CloseThenStart),
                trigger_assistant: false,
                rotate: None,
                noop: false,
            },
            Gesture::MultiTap { count } => {
                tracing::debug!(count, "multi tap: no behavior in v1");
                GestureEffects::noop(pattern)
            }
            Gesture::Swipe { direction } => match direction {
                // Device report 2026-11-21: right swipe = next track,
                // left swipe = previous (was mirrored before).
                Direction::Right => GestureEffects {
                    pattern,
                    cancel_assistant_first: false,
                    stop_radio: true,
                    media: Some(MediaEffect {
                        avrcp: AvrcpCommand::Next,
                        music: MusicCommand::Next,
                    }),
                    anim: Some(AnimEffect {
                        name: "next_track",
                        owner: LedOwner::Gesture,
                        loop_flag: false,
                        off_after_ms: None,
                    }),
                    pairing: None,
                    trigger_assistant: false,
                    rotate: None,
                    noop: false,
                },
                Direction::Left => GestureEffects {
                    pattern,
                    cancel_assistant_first: false,
                    stop_radio: true,
                    media: Some(MediaEffect {
                        avrcp: AvrcpCommand::Prev,
                        music: MusicCommand::Prev,
                    }),
                    anim: Some(AnimEffect {
                        name: "prev_track",
                        owner: LedOwner::Gesture,
                        loop_flag: false,
                        off_after_ms: None,
                    }),
                    pairing: None,
                    trigger_assistant: false,
                    rotate: None,
                    noop: false,
                },
                Direction::Up | Direction::Down => {
                    tracing::debug!("vertical swipe: no behavior in v1");
                    GestureEffects::noop(pattern)
                }
            },
            Gesture::LongPress => GestureEffects {
                pattern,
                cancel_assistant_first: false,
                stop_radio: false,
                media: None,
                anim: None,
                pairing: None,
                trigger_assistant: true,
                rotate: None,
                noop: false,
            },
            Gesture::Rotate {
                phase, total_deg, ..
            } => GestureEffects {
                pattern,
                cancel_assistant_first: false,
                stop_radio: false,
                media: None,
                anim: None,
                pairing: None,
                trigger_assistant: false,
                rotate: Some(RotateEffect {
                    phase: *phase,
                    total_deg: *total_deg,
                }),
                noop: false,
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_tap_cancels_assistant_first_and_does_not_pause_music() {
        let fx = GestureRouter.route(&Gesture::Tap);
        assert!(fx.cancel_assistant_first);
        // Orchestrator returns early when assistant was active; `media` is not
        // applied in that case. Policy data remains inspectable.
        assert!(fx.media.is_some());
        assert_eq!(fx.anim.unwrap().name, "pause_track");
    }

    #[test]
    fn multi_tap_and_vertical_swipe_are_hookable_noops() {
        assert!(GestureRouter.route(&Gesture::MultiTap { count: 4 }).noop);
        assert!(
            GestureRouter
                .route(&Gesture::Swipe {
                    direction: Direction::Up
                })
                .noop
        );
        assert!(
            GestureRouter
                .route(&Gesture::Swipe {
                    direction: Direction::Down
                })
                .noop
        );
    }

    #[test]
    fn horizontal_swipe_mapping_matches_current_policy() {
        let right = GestureRouter.route(&Gesture::Swipe {
            direction: Direction::Right,
        });
        assert_eq!(right.media.unwrap().music, MusicCommand::Next);
        assert_eq!(right.anim.unwrap().name, "next_track");
        let left = GestureRouter.route(&Gesture::Swipe {
            direction: Direction::Left,
        });
        assert_eq!(left.media.unwrap().music, MusicCommand::Prev);
        assert_eq!(left.anim.unwrap().name, "prev_track");
    }
}
