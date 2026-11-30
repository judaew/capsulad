//! Open-Meteo weather facts for the assistant.
//!
//! The background cache keeps the home forecast in memory so a plain "what is
//! the weather" turn needs no network request at answer time. Named locations
//! use the Open-Meteo geocoding API once, then the same forecast endpoint.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::Value;

use crate::config::Config;
use crate::error::{CapError, CapResult};

#[derive(Debug, Clone)]
pub struct WeatherDay {
    pub code: u64,
    pub max: f64,
    pub min: f64,
}

#[derive(Debug, Clone)]
pub struct WeatherSnapshot {
    pub days: Vec<WeatherDay>,
}

impl WeatherSnapshot {
    fn phrase(&self, days_ahead: usize) -> &'static str {
        self.days
            .get(days_ahead)
            .map(|d| weather_phrase(d.code))
            .unwrap_or("unknown conditions")
    }

    fn temp(&self, days_ahead: usize, high: bool) -> i32 {
        self.days
            .get(days_ahead)
            .map(|d| if high { d.max } else { d.min })
            .unwrap_or(0.0)
            .round() as i32
    }

    /// Compact context for the first LLM call. Only the first three days are
    /// included: that covers "today", "tomorrow" and "the day after tomorrow"
    /// without spending tokens on the full sixteen-day forecast.
    pub fn context_line(&self) -> String {
        let names = ["today", "tomorrow", "the day after tomorrow"];
        let mut parts = Vec::new();
        for (offset, name) in names.iter().enumerate() {
            if offset >= self.days.len() {
                break;
            }
            parts.push(format!(
                "{} {}, high {} C, low {} C",
                name,
                self.phrase(offset),
                self.temp(offset, true),
                self.temp(offset, false)
            ));
        }
        if parts.is_empty() {
            String::new()
        } else {
            format!("Weather at home: {}.", parts.join("; "))
        }
    }

    /// Fact text for the short second LLM call.
    pub fn fact_line(&self, days_ahead: usize) -> CapResult<String> {
        let name = match days_ahead {
            0 => "today".to_string(),
            1 => "tomorrow".to_string(),
            2 => "the day after tomorrow".to_string(),
            n => format!("in {n} days"),
        };
        if days_ahead >= self.days.len() {
            return Err(CapError::Other(format!("no forecast available for {name}")));
        }
        Ok(format!(
            "Weather for {}: {}, high {} degrees Celsius, low {} degrees Celsius.",
            name,
            self.phrase(days_ahead),
            self.temp(days_ahead, true),
            self.temp(days_ahead, false)
        ))
    }
}

/// WMO weather codes used by Open-Meteo.
pub fn weather_phrase(code: u64) -> &'static str {
    match code {
        0 => "clear sky",
        1 => "mainly clear",
        2 => "partly cloudy",
        3 => "overcast",
        45 | 48 => "fog",
        51 | 53 | 55 => "drizzle",
        56 | 57 => "freezing drizzle",
        61 | 63 | 65 => "rain",
        66 | 67 => "freezing rain",
        71 | 73 | 75 => "snowfall",
        77 => "snow grains",
        80..=82 => "rain showers",
        85 | 86 => "snow showers",
        95 => "thunderstorm",
        96 | 99 => "thunderstorm with hail",
        _ => "unsettled weather",
    }
}

/// In-memory home forecast, refreshed by a background thread.
#[derive(Clone)]
pub struct WeatherCache {
    snapshot: Arc<Mutex<Option<WeatherSnapshot>>>,
    stop: Arc<AtomicBool>,
}

impl WeatherCache {
    /// Build the cache and start its refresh thread when a home location and
    /// an interval are configured.
    pub fn start(cfg: Arc<Config>) -> WeatherCache {
        let cache = WeatherCache {
            snapshot: Arc::new(Mutex::new(None)),
            stop: Arc::new(AtomicBool::new(false)),
        };
        if cfg.assistant_weather_refresh_min == 0
            || (cfg.assistant_latitude == 0.0 && cfg.assistant_longitude == 0.0)
        {
            tracing::info!("assistant weather cache disabled");
            return cache;
        }
        let worker = cache.clone();
        let stop = cache.stop.clone();
        let thread_cfg = cfg.clone();
        if let Err(e) = std::thread::Builder::new()
            .name("assistant-weather".into())
            .spawn(move || {
                let interval = Duration::from_secs(thread_cfg.assistant_weather_refresh_min * 60);
                loop {
                    match fetch_forecast(
                        &thread_cfg,
                        thread_cfg.assistant_latitude,
                        thread_cfg.assistant_longitude,
                    ) {
                        Ok(snapshot) => {
                            tracing::info!(
                                days = snapshot.days.len(),
                                "assistant weather cache refreshed"
                            );
                            *worker.snapshot.lock().unwrap_or_else(|e| e.into_inner()) =
                                Some(snapshot);
                        }
                        Err(e) => tracing::warn!(error = %e, "assistant weather refresh failed"),
                    }
                    // Sleep in short slices so shutdown does not wait a full
                    // refresh interval.
                    let mut waited = Duration::ZERO;
                    while waited < interval {
                        if stop.load(Ordering::SeqCst) {
                            return;
                        }
                        std::thread::sleep(Duration::from_secs(1));
                        waited += Duration::from_secs(1);
                    }
                    if stop.load(Ordering::SeqCst) {
                        return;
                    }
                }
            })
        {
            tracing::warn!(error = %e, "assistant weather refresh thread unavailable");
        }
        cache
    }

    pub fn snapshot(&self) -> Option<WeatherSnapshot> {
        self.snapshot
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    pub fn stop(&self) {
        self.stop.store(true, Ordering::SeqCst);
    }

    /// Fetch synchronously when the cache is empty or stale.
    pub fn refresh_now(&self, cfg: &Config) -> CapResult<WeatherSnapshot> {
        if cfg.assistant_latitude == 0.0 && cfg.assistant_longitude == 0.0 {
            return Err(CapError::Config(
                "assistant home weather coordinates are not configured".into(),
            ));
        }
        let snapshot = fetch_forecast(cfg, cfg.assistant_latitude, cfg.assistant_longitude)?;
        *self.snapshot.lock().unwrap_or_else(|e| e.into_inner()) = Some(snapshot.clone());
        Ok(snapshot)
    }
}

fn agent(timeout: u64) -> ureq::Agent {
    let config = ureq::config::Config::builder()
        .timeout_global(Some(Duration::from_secs(timeout.max(1))))
        .http_status_as_error(false)
        .build();
    ureq::Agent::new_with_config(config)
}

fn status_error(context: &str, status: u16, body: &[u8]) -> CapError {
    let text = String::from_utf8_lossy(body);
    let flat: String = text
        .trim()
        .chars()
        .map(|c| if c.is_whitespace() { ' ' } else { c })
        .take(400)
        .collect();
    CapError::Other(format!("{context}: HTTP {status}: {flat}"))
}

fn get_json(agent_: &ureq::Agent, url: &str, context: &str) -> CapResult<Value> {
    let response = agent_
        .get(url)
        .call()
        .map_err(|e| CapError::Other(format!("{context}: {e}")))?;
    let status = response.status().as_u16();
    let body = response
        .into_body()
        .read_to_vec()
        .map_err(|e| CapError::Other(format!("{context} body: {e}")))?;
    if !(200..300).contains(&status) {
        return Err(status_error(context, status, &body));
    }
    Ok(serde_json::from_slice(&body)?)
}

fn encode_query(value: &str) -> String {
    let mut out = String::new();
    for byte in value.trim().bytes() {
        match byte {
            b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'-' | b'_' | b'.' => out.push(byte as char),
            b' ' => out.push('+'),
            other => out.push_str(&format!("%{other:02X}")),
        }
    }
    out
}

fn forecast_url(cfg: &Config, latitude: f64, longitude: f64) -> String {
    format!(
        "{}?latitude={}&longitude={}&current=temperature_2m,weather_code&daily=weather_code,temperature_2m_max,temperature_2m_min&forecast_days={}&timezone=auto",
        cfg.assistant_weather_url,
        latitude,
        longitude,
        cfg.assistant_weather_forecast_days.max(1)
    )
}

fn parse_forecast(value: &Value) -> WeatherSnapshot {
    let mut days = Vec::new();
    if let Some(codes) = value["daily"]["weather_code"].as_array() {
        for (index, code) in codes.iter().enumerate() {
            days.push(WeatherDay {
                code: code.as_u64().unwrap_or(0),
                max: value["daily"]["temperature_2m_max"][index]
                    .as_f64()
                    .unwrap_or(0.0),
                min: value["daily"]["temperature_2m_min"][index]
                    .as_f64()
                    .unwrap_or(0.0),
            });
        }
    }
    if days.is_empty() {
        if let Some(code) = value["current"]["weather_code"].as_u64() {
            let temp = value["current"]["temperature_2m"].as_f64().unwrap_or(0.0);
            days.push(WeatherDay {
                code,
                max: temp,
                min: temp,
            });
        }
    }
    WeatherSnapshot { days }
}

/// Fetch the configured home forecast.
pub fn fetch_forecast(cfg: &Config, latitude: f64, longitude: f64) -> CapResult<WeatherSnapshot> {
    let client = agent(cfg.assistant_weather_timeout_s);
    let url = forecast_url(cfg, latitude, longitude);
    tracing::debug!(%url, "Open-Meteo forecast request");
    let value = get_json(&client, &url, "Open-Meteo forecast")?;
    Ok(parse_forecast(&value))
}

/// Resolve a city name through Open-Meteo geocoding.
pub fn geocode(cfg: &Config, name: &str) -> CapResult<(f64, f64, String)> {
    let client = agent(cfg.assistant_weather_timeout_s);
    let url = format!(
        "{}?name={}&count=1&format=json",
        cfg.assistant_weather_geocode_url,
        encode_query(name)
    );
    tracing::debug!(%url, "Open-Meteo geocoding request");
    let value = get_json(&client, &url, "Open-Meteo geocoding")?;
    let first = value["results"]
        .as_array()
        .and_then(|r| r.first())
        .ok_or_else(|| CapError::Other(format!("location '{name}' not found")))?;
    let latitude = first["latitude"]
        .as_f64()
        .ok_or_else(|| CapError::Other("geocoding result has no latitude".into()))?;
    let longitude = first["longitude"]
        .as_f64()
        .ok_or_else(|| CapError::Other("geocoding result has no longitude".into()))?;
    let label = first["name"].as_str().unwrap_or(name).to_string();
    Ok((latitude, longitude, label))
}

/// Full named-location fact for the short second LLM call.
pub fn named_fact(cfg: &Config, name: &str, days_ahead: usize) -> CapResult<String> {
    let (latitude, longitude, label) = geocode(cfg, name)?;
    let snapshot = fetch_forecast(cfg, latitude, longitude)?;
    let fact = snapshot.fact_line(days_ahead)?;
    Ok(format!("Location: {label}. {fact}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn snapshot() -> WeatherSnapshot {
        WeatherSnapshot {
            days: vec![
                WeatherDay {
                    code: 61,
                    max: 12.4,
                    min: 8.2,
                },
                WeatherDay {
                    code: 0,
                    max: 15.6,
                    min: 7.1,
                },
                WeatherDay {
                    code: 3,
                    max: 13.0,
                    min: 9.0,
                },
            ],
        }
    }

    #[test]
    fn context_line_covers_first_three_days_without_decimals() {
        let line = snapshot().context_line();
        assert!(line.contains("today rain, high 12 C"));
        assert!(line.contains("tomorrow clear sky, high 16 C"));
        assert!(line.contains("the day after tomorrow overcast"));
    }

    #[test]
    fn fact_line_rejects_days_outside_the_forecast() {
        assert!(snapshot().fact_line(1).unwrap().contains("tomorrow"));
        assert!(snapshot().fact_line(3).is_err());
    }

    #[test]
    fn wmo_codes_map_to_english_words() {
        assert_eq!(weather_phrase(0), "clear sky");
        assert_eq!(weather_phrase(61), "rain");
        assert_eq!(weather_phrase(95), "thunderstorm");
    }

    #[test]
    fn refresh_now_rejects_unconfigured_home() {
        let cache = WeatherCache {
            snapshot: Arc::new(Mutex::new(None)),
            stop: Arc::new(AtomicBool::new(false)),
        };
        assert!(cache.refresh_now(&Config::default()).is_err());
    }

    #[test]
    fn forecast_url_requests_the_full_supported_horizon() {
        let cfg = Config::default();
        let url = forecast_url(&cfg, 50.45, 30.52);
        assert!(url.contains("latitude=50.45"));
        assert!(url.contains("forecast_days=16"));
        assert!(url.contains("timezone=auto"));
    }
}
