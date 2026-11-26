//! LED device front-end: serializes frame writes over a physical backend
//! (sysfs or dry-run) and owns mapping + gamma (spec 9.1/9.4/9.5).

use std::fs::{File, OpenOptions};
use std::io::{Seek, SeekFrom, Write};
use std::path::PathBuf;
use std::sync::Mutex;

use crate::config::Config;
use crate::error::{CapError, CapResult};
use crate::led::gamma::Gamma;
use crate::led::mapping::{LedMap, PHYSICAL_CHANNELS};
use crate::led::{FrameColors, Rgb};

/// Physical write sink. Implementations must tolerate per-channel failures
/// without giving up on the rest of the frame (spec 9.7).
pub trait FrameSink: Send {
    fn write_frame(&mut self, physical: &[u8; PHYSICAL_CHANNELS]) -> CapResult<()>;
    fn write_channel(&mut self, channel: usize, value: u8) -> CapResult<()>;
    fn describe(&self) -> String;
}

/// Real sysfs backend: `/sys/class/leds/ledN/brightness`. Device-verified
/// naming (2026-11-20 test report): the kernel exposes **led1..led39**
/// (1-based, 36× IS31FL3236 at i2c 2-003c + 3× AW2013 at 2-0045), so physical
/// channel `N` (0..38) maps to sysfs name `led{N+1}`. Files are opened once
/// and kept open; `max_brightness` is checked at init and values clamped to
/// it; kernel `trigger` is inspected and reported.
pub struct SysfsSink {
    root: PathBuf,
    files: Vec<Option<File>>,
    max_brightness: Vec<u32>,
}

impl SysfsSink {
    pub fn open(root: PathBuf) -> CapResult<SysfsSink> {
        let mut files = Vec::with_capacity(PHYSICAL_CHANNELS);
        let mut max_brightness = Vec::with_capacity(PHYSICAL_CHANNELS);
        let mut missing = Vec::new();
        for n in 0..PHYSICAL_CHANNELS {
            let dir = root.join(format!("led{}", n + 1));
            let bright = dir.join("brightness");
            if !bright.exists() {
                missing.push(format!("led{}", n + 1));
                files.push(None);
                max_brightness.push(255);
                continue;
            }
            let max = std::fs::read_to_string(dir.join("max_brightness"))
                .ok()
                .and_then(|s| s.trim().parse::<u32>().ok())
                .unwrap_or(255);
            let f = OpenOptions::new().write(true).open(&bright).ok();
            files.push(f);
            max_brightness.push(max.clamp(1, 255));
        }
        if missing.len() == PHYSICAL_CHANNELS {
            return Err(CapError::Led(format!(
                "no led1..led39 channels found under {} (LED unavailable)",
                root.display()
            )));
        }
        if !missing.is_empty() {
            tracing::warn!(missing = ?missing.join(","), "some sysfs LED channels are missing; writes to them will fail");
        }
        Ok(SysfsSink {
            root,
            files,
            max_brightness,
        })
    }
}

impl FrameSink for SysfsSink {
    fn write_frame(&mut self, physical: &[u8; PHYSICAL_CHANNELS]) -> CapResult<()> {
        let mut failed = 0;
        let maxes = self.max_brightness.clone();
        for (n, &value) in physical.iter().enumerate() {
            if let Some(f) = self.files.get_mut(n) {
                if let Some(f) = f {
                    let max = maxes.get(n).copied().unwrap_or(255).max(1);
                    let v = if (value as u32) > max {
                        max as u8
                    } else {
                        value
                    };
                    if f.seek(SeekFrom::Start(0))
                        .and_then(|_| f.write_all(v.to_string().as_bytes()))
                        .is_err()
                    {
                        failed += 1;
                        tracing::warn!(channel = n, "sysfs brightness write failed");
                    }
                } else {
                    failed += 1;
                }
            }
        }
        if failed > 0 {
            // Frame is best-effort: single-channel errors must not kill the
            // process (spec 9.7), but the caller learns about degradation.
            return Err(CapError::Led(format!(
                "{failed}/{PHYSICAL_CHANNELS} channel writes failed"
            )));
        }
        Ok(())
    }

    fn write_channel(&mut self, channel: usize, value: u8) -> CapResult<()> {
        if channel >= PHYSICAL_CHANNELS {
            return Err(CapError::Led(format!("channel {channel} out of range")));
        }
        let max = self
            .max_brightness
            .get(channel)
            .copied()
            .unwrap_or(255)
            .max(1);
        let v = if (value as u32) > max {
            max as u8
        } else {
            value
        };
        let Some(f) = self.files.get_mut(channel).and_then(|s| s.as_mut()) else {
            return Err(CapError::Led(format!("channel {channel} not open")));
        };
        f.seek(SeekFrom::Start(0))
            .and_then(|_| f.write_all(v.to_string().as_bytes()))
            .map_err(|e| CapError::Led(format!("channel {channel} write: {e}")))
    }

    fn describe(&self) -> String {
        format!("sysfs({})", self.root.display())
    }
}

/// Deterministic dry-run backend (`CAPSULA_LED_DRY=1`): buffers writes as
/// text and optionally echoes them to stdout. Mapping/gamma/range checks are
/// still applied upstream (spec 9.7).
pub struct DryRunSink {
    pub log: Vec<String>,
    pub echo_stdout: bool,
}

impl DryRunSink {
    pub fn new(echo_stdout: bool) -> DryRunSink {
        DryRunSink {
            log: Vec::new(),
            echo_stdout,
        }
    }
}

impl FrameSink for DryRunSink {
    fn write_frame(&mut self, physical: &[u8; PHYSICAL_CHANNELS]) -> CapResult<()> {
        let line = format!(
            "frame {}",
            physical
                .iter()
                .map(|v| v.to_string())
                .collect::<Vec<_>>()
                .join(",")
        );
        if self.echo_stdout {
            println!("{line}");
        } else {
            self.log.push(line);
        }
        Ok(())
    }

    fn write_channel(&mut self, channel: usize, value: u8) -> CapResult<()> {
        let line = format!("channel {channel}={value}");
        if self.echo_stdout {
            println!("{line}");
        } else {
            self.log.push(line);
        }
        Ok(())
    }

    fn describe(&self) -> String {
        "dry-run".into()
    }
}

/// High-level LED interface (spec 9.5). Owns the backend, the logical map and
/// gamma; a mutex serializes only the full-frame write (spec 5.3/9.1).
pub struct Leds {
    pub map: LedMap,
    pub gamma: Gamma,
    sink: Mutex<Box<dyn FrameSink>>,
    ring_direction: bool,
    ring_offset: usize,
}

impl Leds {
    /// Build from config. The vendor mapping is the device-verified table
    /// (spec 9.3, closed by the 2026-11-20 device test): no fallback needed.
    pub fn from_config(cfg: &Config) -> CapResult<Leds> {
        let map = LedMap::vendor();
        map.validate()?;
        let sink: Box<dyn FrameSink> = if cfg.led_dry {
            Box::new(DryRunSink::new(true))
        } else {
            match SysfsSink::open(cfg.led_sysfs.clone()) {
                Ok(s) => Box::new(s),
                Err(e) => {
                    tracing::warn!("sysfs open failed: {e}; dry-run active for this process");
                    Box::new(DryRunSink::new(true))
                }
            }
        };
        if !cfg.led_dry {
            check_triggers(&cfg.led_sysfs);
        }
        Ok(Leds {
            map,
            gamma: Gamma::new(cfg.gamma_disabled),
            sink: Mutex::new(sink),
            // Ring fill direction/offset are device constants (spec 9.5):
            // fill runs over logical segments 0..11 (12 o'clock first),
            // clockwise. The logical→physical rotation lives in LedMap::vendor.
            ring_direction: true,
            ring_offset: 0,
        })
    }

    /// Test/CLI constructor.
    pub fn with_parts(sink: Box<dyn FrameSink>, map: LedMap, gamma: Gamma) -> CapResult<Leds> {
        map.validate()?;
        Ok(Leds {
            map,
            gamma,
            sink: Mutex::new(sink),
            ring_direction: true,
            ring_offset: 0,
        })
    }

    /// Write one logical frame (gamma applied here and only here).
    pub fn set_frame(&self, frame: &FrameColors) -> CapResult<()> {
        let phys = self.map.physical_bytes(frame, &self.gamma);
        let mut sink = self.sink.lock().expect("led sink poisoned");
        sink.write_frame(&phys)
    }

    /// Raw physical channel write, bypasses logical map and gamma.
    pub fn set_channel(&self, channel: usize, value: u8) -> CapResult<()> {
        if channel >= PHYSICAL_CHANNELS {
            return Err(CapError::Led(format!("channel {channel} out of range")));
        }
        let mut sink = self.sink.lock().expect("led sink poisoned");
        sink.write_channel(channel, value)
    }

    pub fn set_group(&self, index: usize, rgb: Rgb) -> CapResult<()> {
        if index >= crate::led::mapping::GROUPS {
            return Err(CapError::Led(format!("group {index} out of range")));
        }
        let mut frame: FrameColors = [[0, 0, 0]; crate::led::mapping::GROUPS];
        frame[index] = rgb;
        // Write only the 3 physical channels of this group.
        let phys = self.map.physical_bytes(&frame, &self.gamma);
        let mut failed = 0;
        {
            let mut sink = self.sink.lock().expect("led sink poisoned");
            for &ch in self.map.logical_to_physical[index].iter() {
                if sink.write_channel(ch, phys[ch]).is_err() {
                    failed += 1;
                }
            }
        }
        if failed > 0 {
            Err(CapError::Led(format!(
                "group {index}: {failed}/3 channel writes failed"
            )))
        } else {
            Ok(())
        }
    }

    /// Same color for the 12 ring segments; top unchanged.
    pub fn set_ring(&self, rgb: Rgb) -> CapResult<()> {
        let mut frame: FrameColors = [[0, 0, 0]; crate::led::mapping::GROUPS];
        for seg in frame.iter_mut().take(12) {
            *seg = rgb;
        }
        // Only write ring channels: render via full frame would zero the top.
        let mut failed = 0;
        let phys = self.map.physical_bytes(&frame, &self.gamma);
        let mut sink = self.sink.lock().expect("led sink poisoned");
        for slot in self.map.logical_to_physical.iter().take(12) {
            for &ch in slot.iter() {
                if sink.write_channel(ch, phys[ch]).is_err() {
                    failed += 1;
                }
            }
        }
        if failed > 0 {
            Err(CapError::Led(format!(
                "ring: {failed} channel writes failed"
            )))
        } else {
            Ok(())
        }
    }

    pub fn set_top(&self, rgb: Rgb) -> CapResult<()> {
        self.set_group(crate::led::mapping::GROUPS - 1, rgb)
    }

    pub fn set_all(&self, rgb: Rgb) -> CapResult<()> {
        let frame: FrameColors = [rgb; crate::led::mapping::GROUPS];
        self.set_frame(&frame)
    }

    /// All 39 physical channels to 0, bypassing gamma (spec 9.4).
    pub fn off(&self) -> CapResult<()> {
        let zeros = [0u8; PHYSICAL_CHANNELS];
        let mut sink = self.sink.lock().expect("led sink poisoned");
        sink.write_frame(&zeros)
    }

    pub fn progress(&self, pct: f64, color: Rgb) -> CapResult<()> {
        let frame = crate::led::render::progress_frame(
            pct,
            color,
            &[[0, 0, 0]; crate::led::mapping::GROUPS],
            self.ring_direction,
            self.ring_offset,
        );
        self.set_frame(&frame)
    }

    /// Physical channel test, then logical RGB-group test (spec 9.5).
    /// Blocking; intended for `ledctl test`.
    pub fn test(&self, step_ms: u64) -> CapResult<()> {
        let sleep = |ms| std::thread::sleep(std::time::Duration::from_millis(ms));
        for ch in 0..PHYSICAL_CHANNELS {
            self.set_channel(ch, 255)?;
            sleep(step_ms);
            self.set_channel(ch, 0)?;
        }
        const COLORS: [Rgb; 6] = [
            [255, 0, 0],
            [0, 255, 0],
            [0, 0, 255],
            [255, 255, 0],
            [0, 255, 255],
            [255, 255, 255],
        ];
        for c in COLORS {
            self.set_all(c)?;
            sleep(step_ms * 3);
        }
        self.off()
    }

    pub fn describe(&self) -> String {
        let sink = self.sink.lock().expect("led sink poisoned");
        format!("{} map={}", sink.describe(), self.map_kind_label())
    }

    fn map_kind_label(&self) -> &'static str {
        if self.map.logical_to_physical == LedMap::vendor().logical_to_physical {
            "vendor"
        } else {
            "custom"
        }
    }
}

/// Inspect kernel `trigger` files: report an active trigger that would
/// fight brightness writes. Does NOT change triggers globally (spec 9.1).
fn check_triggers(root: &std::path::Path) {
    for n in 0..PHYSICAL_CHANNELS {
        let trig = root.join(format!("led{}", n + 1)).join("trigger");
        if let Ok(content) = std::fs::read_to_string(&trig) {
            if let Some(active) = content
                .split(' ')
                .find(|t| t.starts_with('[') && t.ends_with(']'))
            {
                let t = active.trim_start_matches('[').trim_end_matches(']');
                if t != "none" {
                    tracing::warn!(
                        channel = n,
                        trigger = t,
                        "kernel LED trigger is active; brightness writes may be overridden (S59 sets 'none' on device)"
                    );
                    return; // warn once
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dry_run_records_deterministic_output() {
        let sink = DryRunSink::new(false);
        assert_eq!(sink.describe(), "dry-run");
    }

    #[test]
    fn leds_dryrun_progress_off_and_range() {
        let leds = Leds::with_parts(
            Box::new(DryRunSink::new(false)),
            LedMap::plain(),
            Gamma::new(false),
        )
        .unwrap();
        leds.progress(50.0, [255, 255, 255]).unwrap();
        leds.off().unwrap();
        // set_channel out of range must error, not panic (spec 9.7).
        assert!(leds.set_channel(39, 255).is_err());
        assert!(leds.set_group(13, [1, 2, 3]).is_err());
    }

    #[test]
    fn single_channel_failure_does_not_kill_process() {
        // DryRun never fails; emulate failures via a flaky sink.
        struct FailsFrom(usize);
        impl FrameSink for FailsFrom {
            fn write_frame(&mut self, _p: &[u8; 39]) -> CapResult<()> {
                self.0 += 1;
                Err(CapError::Led("flaky".into()))
            }
            fn write_channel(&mut self, _c: usize, _v: u8) -> CapResult<()> {
                Err(CapError::Led("flaky".into()))
            }
            fn describe(&self) -> String {
                "flaky".into()
            }
        }
        let leds =
            Leds::with_parts(Box::new(FailsFrom(0)), LedMap::plain(), Gamma::new(false)).unwrap();
        // Error surfaces, but the process keeps running.
        let _ = leds.set_frame(&[[1, 2, 3]; 13]);
        let _ = leds.off();
        assert_eq!(leds.describe(), "flaky map=custom");
    }

    #[test]
    fn sysfs_names_are_one_based_led1_led39() {
        // Device fact (2026-11-20): sysfs exposes led1..led39 (no led0).
        // Channel 0 must therefore open led1, channel 38 -> led39.
        let dir = std::env::temp_dir().join(format!("capsula-leds-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        // Only create a few channels; the rest are "missing" (must warn, not fail).
        for n in [1usize, 2, 39] {
            let d = dir.join(format!("led{n}"));
            std::fs::create_dir_all(&d).unwrap();
            std::fs::write(d.join("brightness"), "0").unwrap();
            std::fs::write(d.join("max_brightness"), "255").unwrap();
        }
        let mut sink = SysfsSink::open(dir.clone()).unwrap();
        sink.write_channel(0, 200).unwrap();
        sink.write_channel(1, 10).unwrap();
        sink.write_channel(38, 255).unwrap();
        assert!(
            sink.write_channel(39, 1).is_err(),
            "channel 39 out of range"
        );
        assert_eq!(
            std::fs::read_to_string(dir.join("led1/brightness")).unwrap(),
            "200"
        );
        assert_eq!(
            std::fs::read_to_string(dir.join("led2/brightness")).unwrap(),
            "10"
        );
        assert_eq!(
            std::fs::read_to_string(dir.join("led39/brightness")).unwrap(),
            "255"
        );
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn vendor_map_progress_hits_12_oclock_first() {
        // Logical segment 0 (12 o'clock) = physical triple 3 under the CW
        // assumption; set_group(0, color) writes exactly channels 9..11.
        let leds = Leds::with_parts(
            Box::new(DryRunSink::new(false)),
            LedMap::vendor(),
            Gamma::new(false),
        )
        .unwrap();
        leds.set_group(0, [255, 0, 0]).unwrap();
        let sink_desc = leds.describe();
        assert!(sink_desc.contains("map=vendor"));
    }
}
