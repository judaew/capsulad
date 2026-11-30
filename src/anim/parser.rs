//! Stock JSON animation parser (spec 10.1/10.2).
//!
//! Confirmed stock format (docs/device-constants.md, "Animations and sounds"):
//! - 37 files: frames with `seconds` (absolute start, float seconds) only;
//! - 16 files: frames with `duration` (float seconds) only;
//! - `colors`: exactly 13 `#RRGGBB` strings for the 13 logical groups
//!   (12-color stereo-pair files are rejected: they are not part of the
//!   behavior table and the logical model is strictly 13);
//! - all frames sorted by `seconds`; parser sorts-with-warning (single
//!   consistent policy everywhere, spec 10.2 rule 5).

use std::path::Path;
use std::time::Duration;

use serde::Deserialize;

use crate::anim::model::{Animation, Frame, Schema, duration_from_f64};
use crate::error::{CapError, CapResult};
use crate::led::{FrameColors, parse_color};

const GROUPS: usize = 13;

#[derive(Debug, Deserialize)]
struct RawFrame {
    #[serde(default)]
    seconds: Option<f64>,
    #[serde(default)]
    duration: Option<f64>,
    colors: Vec<String>,
}

fn parse_frames(file: &str, raw: Vec<RawFrame>) -> CapResult<Animation> {
    if raw.is_empty() {
        return Err(CapError::InvalidAsset(file.into(), "no frames".into()));
    }

    // Classify schema per file; mixing `seconds` and `duration` in one file is
    // not present in stock assets and is rejected (spec 10.2).
    let mut seconds_count = 0usize;
    let mut duration_count = 0usize;
    for (i, f) in raw.iter().enumerate() {
        if f.seconds.is_some() {
            seconds_count += 1;
        }
        if f.duration.is_some() {
            duration_count += 1;
        }
        if f.seconds.is_some() && f.duration.is_some() {
            return Err(CapError::InvalidAsset(
                file.into(),
                format!("frame {i} has both seconds and duration (stock assets never mix)"),
            ));
        }
    }
    let schema = if seconds_count == raw.len() {
        Schema::Seconds
    } else if duration_count == raw.len() {
        Schema::DurationOnly
    } else {
        return Err(CapError::InvalidAsset(
            file.into(),
            format!(
                "mixed timing schema: {seconds_count} frames with seconds, \
                     {duration_count} with duration, {total} total",
                total = raw.len()
            ),
        ));
    };

    // Colors first (fail fast): exactly 13 groups (spec 10.1).
    let mut colors: Vec<FrameColors> = Vec::with_capacity(raw.len());
    for (i, f) in raw.iter().enumerate() {
        if f.colors.len() != GROUPS {
            return Err(CapError::InvalidAsset(
                file.into(),
                format!(
                    "frame {i}: colors has {} elements, expected {GROUPS}",
                    f.colors.len()
                ),
            ));
        }
        let mut c: FrameColors = [[0, 0, 0]; GROUPS];
        for (g, raw_color) in f.colors.iter().enumerate() {
            c[g] = parse_color(raw_color)
                .map_err(|e| CapError::InvalidAsset(file.into(), format!("frame {i}: {e}")))?;
        }
        colors.push(c);
    }

    let mut frames: Vec<Frame> = match schema {
        Schema::Seconds => {
            let mut out: Vec<Frame> = Vec::with_capacity(raw.len());
            for (i, f) in raw.iter().enumerate() {
                let start = duration_from_f64(f.seconds.unwrap_or_default(), "seconds")
                    .map_err(|e| CapError::InvalidAsset(file.into(), format!("frame {i}: {e}")))?;
                out.push(Frame {
                    start,
                    duration: Duration::ZERO,
                    colors: colors[i],
                });
            }
            // Unsorted frames: sort with warning (consistent policy, spec 10.2.5).
            let original_starts: Vec<Duration> = out.iter().map(|f| f.start).collect();
            let mut sorted = out;
            sorted.sort_by_key(|fr| fr.start);
            let sorted_starts: Vec<Duration> = sorted.iter().map(|f| f.start).collect();
            if sorted_starts != original_starts {
                tracing::warn!(file, "frames were unsorted; sorted by 'seconds'");
            }
            // Derive durations from the gap to the next frame (spec 10.2.3).
            for i in 0..sorted.len().saturating_sub(1) {
                let gap = sorted[i + 1].start.saturating_sub(sorted[i].start);
                if gap.is_zero() {
                    return Err(CapError::InvalidAsset(
                        file.into(),
                        format!("frame {i}: zero gap to next frame"),
                    ));
                }
                sorted[i].duration = gap;
            }
            // Last frame: stock files with `seconds` carry no duration. Use the
            // file's own last inter-frame gap (stock-derived rule, spec 10.2.4),
            // or 1 s for single-frame files; both logged.
            if sorted.len() >= 2 {
                sorted.last_mut().unwrap().duration = sorted[sorted.len() - 2].duration;
            } else {
                tracing::warn!(file, "single frame without duration; defaulting to 1s");
                sorted[0].duration = Duration::from_secs(1);
            }
            sorted
        }
        Schema::DurationOnly => {
            let mut out: Vec<Frame> = Vec::with_capacity(raw.len());
            let mut start = Duration::ZERO;
            for (i, f) in raw.iter().enumerate() {
                let dur = duration_from_f64(f.duration.unwrap_or_default(), "duration")
                    .map_err(|e| CapError::InvalidAsset(file.into(), format!("frame {i}: {e}")))?;
                if dur.is_zero() {
                    return Err(CapError::InvalidAsset(
                        file.into(),
                        format!("frame {i}: zero duration"),
                    ));
                }
                out.push(Frame {
                    start,
                    duration: dur,
                    colors: colors[i],
                });
                start += dur;
            }
            out
        }
    };

    frames.shrink_to_fit();
    let total = frames
        .iter()
        .map(|f| f.start + f.duration)
        .max()
        .unwrap_or(Duration::ZERO);
    let name = Path::new(file)
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| file.to_string());
    Ok(Animation {
        name,
        frames,
        total,
        schema,
    })
}

/// Parse animation JSON text.
pub fn parse_json(text: &str, file_label: &str) -> CapResult<Animation> {
    let raw: Vec<RawFrame> = serde_json::from_str(text)
        .map_err(|e| CapError::InvalidAsset(file_label.into(), format!("json: {e}")))?;
    parse_frames(file_label, raw)
}

/// Parse animation from a file path.
pub fn parse_file(path: &Path) -> CapResult<Animation> {
    let label = path
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.display().to_string());
    let text = std::fs::read_to_string(path)
        .map_err(|e| CapError::InvalidAsset(label.clone(), format!("read: {e}")))?;
    parse_json(&text, &label)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::anim::timeline::seek_index;

    #[test]
    fn seconds_schema_normalization() {
        let json = r##"[
            {"seconds": 0.0, "colors": ["#000000","#000000","#000000","#000000","#000000","#000000","#000000","#000000","#000000","#000000","#000000","#000000","#000000"]},
            {"seconds": 0.1, "colors": ["#ff0000","#000000","#000000","#000000","#000000","#000000","#000000","#000000","#000000","#000000","#000000","#000000","#000000"]},
            {"seconds": 0.3, "colors": ["#000000","#000000","#000000","#000000","#000000","#000000","#000000","#000000","#000000","#000000","#000000","#000000","#0000ff"]}
        ]"##;
        let anim = parse_json(json, "sample.json").unwrap();
        assert_eq!(anim.schema, Schema::Seconds);
        assert_eq!(anim.frames.len(), 3);
        assert_eq!(anim.frames[0].duration.as_secs_f64(), 0.1);
        assert_eq!(anim.frames[1].duration.as_secs_f64(), 0.2);
        // Last frame: falls back to the previous gap (0.2).
        assert_eq!(anim.frames[2].duration.as_secs_f64(), 0.2);
        assert_eq!(anim.total.as_secs_f64(), 0.5);
    }

    #[test]
    fn duration_schema_normalization() {
        let json = r##"[
            {"duration": 0.1, "colors": ["#000000","#000000","#000000","#000000","#000000","#000000","#000000","#000000","#000000","#000000","#000000","#000000","#000000"]},
            {"duration": 0.2, "colors": ["#000000","#000000","#000000","#000000","#000000","#000000","#000000","#000000","#000000","#000000","#000000","#000000","#000000"]}
        ]"##;
        let anim = parse_json(json, "d.json").unwrap();
        assert_eq!(anim.schema, Schema::DurationOnly);
        assert_eq!(anim.frames[0].start.as_secs_f64(), 0.0);
        assert_eq!(anim.frames[1].start.as_secs_f64(), 0.1);
        assert_eq!(anim.frames[1].duration.as_secs_f64(), 0.2);
        assert_eq!(anim.total.as_secs_f64(), 0.3);
    }

    #[test]
    fn twelve_and_fourteen_colors_rejected() {
        let twelve = format!(
            "[{{\"seconds\": 0.0, \"colors\": [{}]}}]",
            ["\"#000000\""; 12].join(",")
        );
        let err = parse_json(&twelve, "12.json").unwrap_err();
        assert!(err.to_string().contains("12 elements"), "{err}");
        let fourteen = format!(
            "[{{\"seconds\": 0.0, \"colors\": [{}]}}]",
            ["\"#000000\""; 14].join(",")
        );
        assert!(parse_json(&fourteen, "14.json").is_err());
    }

    #[test]
    fn invalid_hex_rejected() {
        let json = r##"[{"seconds": 0.0, "colors": ["#zz0000","#000000","#000000","#000000","#000000","#000000","#000000","#000000","#000000","#000000","#000000","#000000","#000000"]}]"##;
        assert!(parse_json(json, "badhex.json").is_err());
    }

    #[test]
    fn unsorted_frames_get_sorted() {
        let json = r##"[
            {"seconds": 0.2, "colors": ["#000000","#000000","#000000","#000000","#000000","#000000","#000000","#000000","#000000","#000000","#000000","#000000","#000000"]},
            {"seconds": 0.0, "colors": ["#010101","#000000","#000000","#000000","#000000","#000000","#000000","#000000","#000000","#000000","#000000","#000000","#000000"]},
            {"seconds": 0.4, "colors": ["#020202","#000000","#000000","#000000","#000000","#000000","#000000","#000000","#000000","#000000","#000000","#000000","#000000"]}
        ]"##;
        let anim = parse_json(json, "unsorted.json").unwrap();
        assert!(anim.frames.windows(2).all(|w| w[0].start <= w[1].start));
        assert_eq!(anim.frames[0].colors[0], [1, 1, 1]);
    }

    #[test]
    fn zero_gap_and_negative_rejected() {
        let json = r##"[
            {"seconds": 0.0, "colors": ["#000000","#000000","#000000","#000000","#000000","#000000","#000000","#000000","#000000","#000000","#000000","#000000","#000000"]},
            {"seconds": 0.0, "colors": ["#000000","#000000","#000000","#000000","#000000","#000000","#000000","#000000","#000000","#000000","#000000","#000000","#000000"]}
        ]"##;
        assert!(parse_json(json, "zero.json").is_err());
        let neg = r##"[{"seconds": -1.0, "colors": ["#000000","#000000","#000000","#000000","#000000","#000000","#000000","#000000","#000000","#000000","#000000","#000000","#000000"]}]"##;
        assert!(parse_json(neg, "neg.json").is_err());
    }

    #[test]
    fn nan_and_infinity_rejected() {
        // serde_json rejects NaN/Infinity tokens; try a huge exponent instead.
        let json = r##"[{"seconds": 1e999, "colors": ["#000000","#000000","#000000","#000000","#000000","#000000","#000000","#000000","#000000","#000000","#000000","#000000","#000000"]}]"##;
        // 1e999 parses as inf in serde_json floats.
        let r = parse_json(json, "inf.json");
        assert!(r.is_err());
    }

    #[test]
    fn seek_endpoints() {
        let json = r##"[
            {"seconds": 0.0, "colors": ["#000000","#000000","#000000","#000000","#000000","#000000","#000000","#000000","#000000","#000000","#000000","#000000","#000000"]},
            {"seconds": 0.5, "colors": ["#000000","#000000","#000000","#000000","#000000","#000000","#000000","#000000","#000000","#000000","#000000","#000000","#000000"]},
            {"seconds": 1.0, "colors": ["#000000","#000000","#000000","#000000","#000000","#000000","#000000","#000000","#000000","#000000","#000000","#000000","#000000"]}
        ]"##;
        let anim = parse_json(json, "s.json").unwrap();
        assert_eq!(seek_index(&anim, 0.0), 0);
        assert_eq!(seek_index(&anim, 50.0), 1);
        assert_eq!(
            seek_index(&anim, 100.0),
            2,
            "100% must return the last frame"
        );
        assert_eq!(
            seek_index(&anim, 75.0),
            2,
            "75% of 1.5s total = 1.125s -> frame at 1.0s"
        );
        assert_eq!(seek_index(&anim, -5.0), 0);
        assert_eq!(seek_index(&anim, 150.0), 2);
    }

    #[test]
    fn mixed_schema_rejected() {
        let json = r##"[
            {"seconds": 0.0, "duration": 0.1, "colors": ["#000000","#000000","#000000","#000000","#000000","#000000","#000000","#000000","#000000","#000000","#000000","#000000","#000000"]}
        ]"##;
        assert!(parse_json(json, "mixed.json").is_err());
    }
}
