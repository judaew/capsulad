//! Lane command types (spec 13).

/// Short UI sound requests (SoundsLane, FIFO bounded, spec 13.1).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SoundRequest {
    /// Stock asset file name, e.g. `13_volume_touch.flac` (never renamed).
    pub name: String,
    /// Coalescable sounds (volume touch) collapse when one is already queued.
    pub coalesce: bool,
}

/// Commands accepted by the SoundsLane worker. `Clear` is used by the voice
/// assistant so a queued UI cannot overlap the spoken answer.
///
/// Every command carries the generation it was created in. A `clear()` bumps
/// the generation, so stale FIFO entries are dropped by the worker even when
/// the bounded queue was full and the `Clear` marker could not be enqueued.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SoundCommand {
    Play { req: SoundRequest, generation: u64 },
    Clear { generation: u64 },
}

impl SoundRequest {
    pub fn new(name: impl Into<String>) -> SoundRequest {
        SoundRequest {
            name: name.into(),
            coalesce: false,
        }
    }

    pub fn coalesce(name: impl Into<String>) -> SoundRequest {
        SoundRequest {
            name: name.into(),
            coalesce: true,
        }
    }
}

/// Music queue commands (MusicLane worker owns all state, spec 13.2).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MusicCommand {
    /// Start current track or the first one.
    Play,
    /// Stop feeding PCM; decoder position is preserved.
    Pause,
    /// Play if paused, pause if playing.
    Toggle,
    /// Next track and start playing.
    Next,
    /// >3s into the track: restart it; otherwise previous track.
    Prev,
    /// Stop playback (position reset to current track start).
    Stop,
    /// Rescan /data/capsula/music.
    Rescan,
    /// Terminate the worker.
    Shutdown,
}
