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
#[non_exhaustive]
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

/// Internet radio channels exposed to the voice assistant.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum RadioChannel {
    Mix1,
    Mix2,
    Dreams,
    /// Venice Classic Radio (VCR Auditorium), Italian classical music.
    Venice,
}

impl RadioChannel {
    /// Stable name used in config keys, logs and intent slots.
    pub fn key(self) -> &'static str {
        match self {
            Self::Mix1 => "mix1",
            Self::Mix2 => "mix2",
            Self::Dreams => "dreams",
            Self::Venice => "venice",
        }
    }

    /// Accept the ways a user can name a channel out loud. The LLM normally
    /// sends a canonical `key`, but spoken slot values and ASR spelling
    /// variants are normalized here too.
    pub fn parse(text: &str) -> Option<Self> {
        let mut normalized = String::with_capacity(text.len());
        for c in text.to_lowercase().chars() {
            let c = match c {
                'ё' => 'е',
                '-' | '\u{2010}' | '\u{2013}' | '\u{2014}' => ' ',
                c if c.is_whitespace() => ' ',
                c => c,
            };
            normalized.push(c);
        }
        let s = normalized.trim();
        if s.is_empty() {
            return Some(Self::Mix1);
        }
        let compact: String = s.chars().filter(|c| !c.is_whitespace()).collect();

        // Sleep channel: dreams / for sleep / Ukrainian "для сну".
        if [
            "dream",
            "sleep",
            "для сну",
            "для сна",
            "сну",
            "сон",
            "спання",
        ]
        .iter()
        .any(|word| s.contains(word))
        {
            return Some(Self::Dreams);
        }
        // Venice Classic Radio: city or country name, station initials.
        if [
            "venice",
            "veneto",
            "vcr",
            "венец",
            "веніц",
            "італ",
            "итал",
            "italy",
            "italia",
        ]
        .iter()
        .any(|word| s.contains(word))
        {
            return Some(Self::Venice);
        }
        // Second mix: digits, English and Slavic words for "two".
        if ["2", "two", "два", "другий", "друга", "второй", "вторая"]
            .iter()
            .any(|word| s.contains(word))
            || compact == "mix2"
            || compact == "микс2"
        {
            return Some(Self::Mix2);
        }
        // First mix is the default for an unqualified "jazz radio" request.
        if ["1", "one", "один", "перший", "первая", "первый"]
            .iter()
            .any(|word| s.contains(word))
            || compact == "mix1"
            || compact == "микс1"
            || ["mix", "мікс", "микс", "jazz", "джаз"]
                .iter()
                .any(|word| s.contains(word))
        {
            return Some(Self::Mix1);
        }
        None
    }
}

/// Commands accepted by the RadioLane worker. Playback starts only for a
/// `Play` command; the worker reconnects on its own until stopped.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum RadioCommand {
    Play { channel: RadioChannel },
    Stop,
    Shutdown,
}

/// Music queue commands (MusicLane worker owns all state, spec 13.2).
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn radio_channel_accepts_spoken_aliases() {
        for (phrase, expected) in [
            ("включи радио джаз", RadioChannel::Mix1),
            ("радио джаз", RadioChannel::Mix1),
            ("микс один", RadioChannel::Mix1),
            ("включи радио джаз два", RadioChannel::Mix2),
            ("радио джаз микс два", RadioChannel::Mix2),
            ("mix 2", RadioChannel::Mix2),
            ("включи радио джаз для сну", RadioChannel::Dreams),
            ("для сна", RadioChannel::Dreams),
            ("sleep channel", RadioChannel::Dreams),
            ("venice", RadioChannel::Venice),
            ("венеція", RadioChannel::Venice),
            ("Венеція", RadioChannel::Venice),
            ("класична музика Венеція", RadioChannel::Venice),
            ("італійська класика", RadioChannel::Venice),
            ("Italy classical", RadioChannel::Venice),
            ("vcr", RadioChannel::Venice),
        ] {
            assert_eq!(RadioChannel::parse(phrase), Some(expected), "{phrase}");
        }
        assert_eq!(RadioChannel::parse("gems"), None);
    }
}
