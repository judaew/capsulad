//! evdev device discovery (spec 11.1): scan all `/dev/input/event*`, match
//! `hy46` (case-insensitive) for touch and `gpio-keys` + `SW_MICROPHONE_INSERT`
//! for the mic switch. Never hardcode event indexes; log ambiguity.

use std::path::{Path, PathBuf};

use evdev::{AbsoluteAxisCode, Device, EventType, KeyCode, SwitchCode};

use crate::error::{CapError, CapResult};
use crate::touch::transform::Axes;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum DeviceKind {
    Touch,
    Mic,
}

#[derive(Debug, Clone)]
pub struct FoundDevice {
    pub path: PathBuf,
    pub name: String,
    pub kind: DeviceKind,
    pub axes: Option<Axes>,
    /// Human-readable match reason for `touchctl --debug`.
    pub reason: String,
}

#[derive(Debug, Default)]
pub struct Discovery {
    /// All scanned device entries (path + name) for --debug output.
    pub scanned: Vec<(PathBuf, String)>,
    /// All matching candidates (ambiguous ones included; spec 11.1).
    pub candidates: Vec<FoundDevice>,
    /// The single selected devices.
    pub touch: Option<FoundDevice>,
    pub mic: Option<FoundDevice>,
}

fn open_device(path: &Path) -> Option<Device> {
    Device::open(path).ok()
}

fn abs_axes(dev: &Device) -> Option<Axes> {
    // evdev 0.13: `get_absinfo()` -> io::Result<Iterator<(code, AbsInfo)>>.
    // The hy46xx_ts panel is multitouch type B (device-verified 2026-11-20):
    // it has ABS_MT_POSITION_X/Y + ABS_MT_TRACKING_ID + BTN_TOUCH but NO
    // ABS_X/ABS_Y, so fall back to the MT axes when the single-touch ones
    // are absent.
    let mut x = None;
    let mut y = None;
    let mut mtx = None;
    let mut mty = None;
    for (code, info) in dev.get_absinfo().ok()? {
        match code {
            AbsoluteAxisCode::ABS_X => x = Some(info),
            AbsoluteAxisCode::ABS_Y => y = Some(info),
            AbsoluteAxisCode::ABS_MT_POSITION_X => mtx = Some(info),
            AbsoluteAxisCode::ABS_MT_POSITION_Y => mty = Some(info),
            _ => {}
        }
    }
    let (x, y) = match (x, y) {
        (Some(x), Some(y)) => (x, y),
        _ => match (mtx, mty) {
            (Some(x), Some(y)) => (x, y),
            _ => return None,
        },
    };
    let axes = Axes {
        x_min: x.minimum(),
        x_max: x.maximum(),
        y_min: y.minimum(),
        y_max: y.maximum(),
    };
    axes.validate().ok()?;
    Some(axes)
}

fn has_mt(dev: &Device) -> bool {
    dev.supported_events().contains(EventType::ABSOLUTE)
        && dev
            .supported_absolute_axes()
            .map(|a| a.contains(AbsoluteAxisCode::ABS_MT_TRACKING_ID))
            .unwrap_or(false)
}

fn has_btn_touch(dev: &Device) -> bool {
    dev.supported_keys()
        .map(|k| k.contains(KeyCode::BTN_TOUCH))
        .unwrap_or(false)
}

/// Scan `input_dir` for matching devices.
pub fn discover(input_dir: &Path) -> CapResult<Discovery> {
    let mut disc = Discovery::default();
    let entries = std::fs::read_dir(input_dir)
        .map_err(|e| CapError::Evdev(format!("read_dir {}: {e}", input_dir.display())))?;
    let mut event_paths: Vec<PathBuf> = entries
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            p.file_name()
                .and_then(|n| n.to_str())
                .map(|n| n.starts_with("event"))
                .unwrap_or(false)
        })
        .collect();
    event_paths.sort();

    for path in event_paths {
        let Some(dev) = open_device(&path) else {
            continue;
        };
        let name = dev.name().unwrap_or_default().to_string();
        disc.scanned.push((path.clone(), name.clone()));
        let lower = name.to_lowercase();

        if lower.contains("hy46") {
            let axes = abs_axes(&dev);
            let mt = has_mt(&dev);
            let btn = has_btn_touch(&dev);
            if axes.is_some() && (mt || btn) {
                disc.candidates.push(FoundDevice {
                    path: path.clone(),
                    name: name.clone(),
                    kind: DeviceKind::Touch,
                    axes,
                    reason: format!(
                        "name contains 'hy46'; mt_tracking_id={mt} btn_touch={btn} axes=ok"
                    ),
                });
            } else {
                tracing::warn!(path = %path.display(), name = %name,
                    mt = mt, btn_touch = btn, axes = axes.is_some(),
                    "hy46-like device lacks usable axes/capabilities; skipped");
            }
        }

        if lower.contains("gpio-keys") {
            let mic_cap = dev
                .supported_switches()
                .map(|s| s.contains(SwitchCode::SW_MICROPHONE_INSERT))
                .unwrap_or(false);
            if mic_cap {
                disc.candidates.push(FoundDevice {
                    path: path.clone(),
                    name: name.clone(),
                    kind: DeviceKind::Mic,
                    axes: None,
                    reason: "name contains 'gpio-keys' and SW_MICROPHONE_INSERT capability".into(),
                });
            }
        }
    }

    // Select: prefer the first candidate with axes for touch; keep ambiguity
    // visible (spec 11.1).
    let touches: Vec<&FoundDevice> = disc
        .candidates
        .iter()
        .filter(|c| c.kind == DeviceKind::Touch)
        .collect();
    if touches.len() > 1 {
        tracing::warn!(
            paths = ?touches.iter().map(|t| t.path.display().to_string()).collect::<Vec<_>>(),
            "multiple hy46 touch candidates; using the first"
        );
    }
    disc.touch = touches.first().cloned().cloned();
    let mics: Vec<&FoundDevice> = disc
        .candidates
        .iter()
        .filter(|c| c.kind == DeviceKind::Mic)
        .collect();
    if mics.len() > 1 {
        tracing::warn!(
            paths = ?mics.iter().map(|t| t.path.display().to_string()).collect::<Vec<_>>(),
            "multiple gpio-keys mic candidates; using the first"
        );
    }
    disc.mic = mics.first().cloned().cloned();
    Ok(disc)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn discover_missing_dir_is_clean_error() {
        let r = discover(Path::new("/nonexistent-input-dir"));
        assert!(r.is_err());
        // And the error must not be a panic type.
        assert!(matches!(r.unwrap_err(), crate::error::CapError::Evdev(_)));
    }
}
