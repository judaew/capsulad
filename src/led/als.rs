//! Ambient light sensor (BH1750) via IIO sysfs.
//!
//! Verified on device (Capsula Large, 2026-11-24):
//! `/sys/bus/iio/devices/iio:device1` has `name = bh1750`,
//! `in_illuminance_raw` and `in_illuminance_scale = 0.833333`; the value in
//! lux is `raw * scale` (standard IIO ABI). The stock `sysmon` reads the same
//! sensor through `/sys/bus/i2c/drivers/bh1750/2-0023/iio:device1/...`.
//!
//! BH1730FVC (I²C `0x29`) is present in the DT but has **no kernel driver** on
//! this rootfs (the stock `sysmon` path for it is dead), so it is deliberately
//! not supported here. See `docs/hardware-unknowns.md`.
//!
//! This module is diagnostics-only: no daemon policy and no I²C ioctls.

use std::fs;
use std::path::{Path, PathBuf};

use crate::error::{CapError, CapResult};

pub const BH1750_NAME: &str = "bh1750";
pub const IIO_ROOT: &str = "/sys/bus/iio/devices";

const RAW_FILE: &str = "in_illuminance_raw";
const SCALE_FILE: &str = "in_illuminance_scale";
const INTEGRATION_TIME_FILE: &str = "in_illuminance_integration_time";

#[derive(Debug, Clone, PartialEq)]
pub struct AmbientLight {
    device: PathBuf,
    name: String,
    scale: f64,
}

impl AmbientLight {
    /// Discover the BH1750 IIO device by its `name` attribute, not by the
    /// `iio:deviceN` index (the index is shared with the SAR ADC and may move).
    pub fn discover() -> CapResult<Self> {
        Self::discover_in(Path::new(IIO_ROOT))
    }

    /// Testable variant of [`Self::discover`] with an explicit sysfs root.
    pub fn discover_in(root: &Path) -> CapResult<Self> {
        let entries = fs::read_dir(root)
            .map_err(|e| CapError::AmbientLight(format!("read {}: {e}", root.display())))?;
        let mut matches = Vec::new();
        for entry in entries {
            let entry = entry
                .map_err(|e| CapError::AmbientLight(format!("read {}: {e}", root.display())))?;
            let path = entry.path();
            if !path.is_dir() {
                continue;
            }
            let Ok(name) = fs::read_to_string(path.join("name")) else {
                continue;
            };
            if name.trim() == BH1750_NAME {
                matches.push(path);
            }
        }
        matches.sort();
        let device = matches.into_iter().next().ok_or_else(|| {
            CapError::AmbientLight(format!(
                "no '{BH1750_NAME}' IIO device under {}",
                root.display()
            ))
        })?;
        Self::open(&device)
    }

    /// Open an explicit IIO device directory; rejects other sensor types.
    pub fn open(device: &Path) -> CapResult<Self> {
        let name = fs::read_to_string(device.join("name"))
            .map_err(|e| CapError::AmbientLight(format!("open {}: {e}", device.display())))?
            .trim()
            .to_string();
        if name != BH1750_NAME {
            return Err(CapError::AmbientLight(format!(
                "{} is '{name}', expected '{BH1750_NAME}' (BH1730FVC has no driver)",
                device.display()
            )));
        }
        let scale_text = fs::read_to_string(device.join(SCALE_FILE))
            .map_err(|e| CapError::AmbientLight(format!("read {SCALE_FILE}: {e}")))?;
        let scale = scale_text.trim().parse::<f64>().map_err(|e| {
            CapError::AmbientLight(format!("parse {SCALE_FILE} '{scale_text}': {e}"))
        })?;
        Ok(Self {
            device: device.to_path_buf(),
            name,
            scale,
        })
    }

    pub fn device(&self) -> &Path {
        &self.device
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn scale(&self) -> f64 {
        self.scale
    }

    /// Raw counter from the IIO device (currently 0..65535).
    pub fn read_raw(&self) -> CapResult<u64> {
        let text = fs::read_to_string(self.device.join(RAW_FILE))
            .map_err(|e| CapError::AmbientLight(format!("read {RAW_FILE}: {e}")))?;
        text.trim()
            .parse::<u64>()
            .map_err(|e| CapError::AmbientLight(format!("parse {RAW_FILE} '{}': {e}", text.trim())))
    }

    /// Convert a raw sample to lux using the device scale.
    pub fn lux_from_raw(&self, raw: u64) -> f64 {
        raw as f64 * self.scale
    }

    /// One-shot lux reading.
    pub fn read_lux(&self) -> CapResult<f64> {
        Ok(self.lux_from_raw(self.read_raw()?))
    }

    /// Measurement time in seconds, when exposed by the driver.
    pub fn integration_time(&self) -> CapResult<Option<f64>> {
        let path = self.device.join(INTEGRATION_TIME_FILE);
        let text = match fs::read_to_string(&path) {
            Ok(t) => t,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) => {
                return Err(CapError::AmbientLight(format!(
                    "read {INTEGRATION_TIME_FILE}: {e}"
                )));
            }
        };
        text.trim()
            .parse::<f64>()
            .map(Some)
            .map_err(|e| CapError::AmbientLight(format!("parse {INTEGRATION_TIME_FILE}: {e}")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn discovers_bh1750_by_name_and_reads_lux() {
        let sensor = AmbientLight::discover_in(Path::new("tests/fixtures/als")).unwrap();
        assert_eq!(sensor.name(), BH1750_NAME);
        assert_eq!(sensor.device().file_name().unwrap(), "iio:device1");
        let raw = sensor.read_raw().unwrap();
        assert_eq!(raw, 1234);
        assert!((sensor.lux_from_raw(raw) - 1028.332922).abs() < 1e-5);
        assert_eq!(sensor.integration_time().unwrap(), Some(0.120060));
    }

    #[test]
    fn missing_device_is_error_not_panic() {
        let err = AmbientLight::discover_in(Path::new("tests/fixtures/als-empty")).unwrap_err();
        assert!(err.to_string().contains(BH1750_NAME));
        let err = AmbientLight::discover_in(Path::new("tests/fixtures/no-such-dir")).unwrap_err();
        assert!(err.to_string().contains("ambient light sensor"));
    }

    #[test]
    fn open_rejects_unsupported_sensor() {
        let path = Path::new("tests/fixtures/als-empty/iio:device0");
        let err = AmbientLight::open(path).unwrap_err();
        assert!(err.to_string().contains("BH1730FVC has no driver"));
    }
}
