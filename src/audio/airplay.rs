//! AirPlay 1 (RAOP) receiver integration.
//!
//! Uses `shairplay-rust` for the RAOP/RTSP/RTP stack and writes decoded PCM to
//! PulseAudio through the existing `pa_simple` wrapper. Audio is decoded by
//! shairplay into interleaved `f32` samples; we convert to s16le for PA.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use shairplay::{Ap1Encryption, AudioFormat, AudioHandler, AudioSession, RaopServer};
use tokio::sync::mpsc;

use crate::audio::pcm::{PcmChunk, PcmSpec};
use crate::audio::pulse::{PulseBufferConfig, PulseSimple};
use crate::config::Config;
use crate::error::{CapError, CapResult};

#[derive(Debug, Clone, PartialEq)]
pub enum AirplayEvent {
    ClientConnected {
        addr: String,
    },
    ClientDisconnected {
        addr: String,
    },
    /// AirPlay volume in dB. 0.0 is max, -144 means mute.
    VolumeDb(f32),
    Error(String),
}

struct Shared {
    cfg: Arc<Config>,
    events: mpsc::Sender<AirplayEvent>,
    duck: Arc<AtomicBool>,
    volume_db: Mutex<f32>,
}

struct Handler {
    shared: Arc<Shared>,
}

impl AudioHandler for Handler {
    fn audio_init(&self, format: AudioFormat) -> Box<dyn AudioSession> {
        tracing::info!(
            channels = format.channels,
            bits = format.bits,
            sample_rate = format.sample_rate,
            "AirPlay audio_init"
        );
        let spec = PcmSpec {
            rate: format.sample_rate,
            channels: format.channels as u16,
        };
        let buffering = PulseBufferConfig {
            tlength_ms: self.shared.cfg.airplay_pa_tlength_ms,
            prebuf_ms: self.shared.cfg.airplay_pa_prebuf_ms,
            minreq_ms: self.shared.cfg.airplay_pa_minreq_ms,
        };
        match PulseSimple::open_with_buffering(
            &self.shared.cfg,
            spec,
            "capsula-airplay",
            Some(buffering),
        ) {
            Ok(stream) => Box::new(Session {
                shared: self.shared.clone(),
                stream: Some(stream),
                spec,
            }),
            Err(e) => {
                tracing::error!(error = %e, "failed to open AirPlay PA stream");
                let _ = self
                    .shared
                    .events
                    .try_send(AirplayEvent::Error(format!("PA open: {e}")));
                Box::new(NullSession)
            }
        }
    }

    fn on_volume(&self, volume: f32) {
        if let Ok(mut v) = self.shared.volume_db.lock() {
            *v = volume;
        }
        let _ = self.shared.events.try_send(AirplayEvent::VolumeDb(volume));
    }

    fn on_client_connected(&self, addr: &str) {
        let _ = self.shared.events.try_send(AirplayEvent::ClientConnected {
            addr: addr.to_string(),
        });
    }

    fn on_client_disconnected(&self, addr: &str) {
        let _ = self
            .shared
            .events
            .try_send(AirplayEvent::ClientDisconnected {
                addr: addr.to_string(),
            });
    }

    fn on_error(&self, error: &shairplay::ShairplayError) {
        let _ = self
            .shared
            .events
            .try_send(AirplayEvent::Error(error.to_string()));
    }
}

struct Session {
    shared: Arc<Shared>,
    stream: Option<PulseSimple>,
    spec: PcmSpec,
}

impl AudioSession for Session {
    fn audio_process(&mut self, samples: &[f32]) {
        let Some(stream) = &self.stream else {
            return;
        };
        if samples.is_empty() {
            return;
        }
        let duck = self.shared.duck.load(Ordering::Relaxed);
        let volume_db = self.shared.volume_db.lock().map(|v| *v).unwrap_or(0.0);
        // AirPlay client volume is mapped to mus_volume in the orchestrator;
        // only apply mute/duck here to avoid double attenuation.
        let gain = if duck || volume_db <= -144.0 {
            0.0
        } else {
            1.0
        };
        let mut data = Vec::with_capacity(samples.len());
        for &s in samples {
            let v = (s * gain).clamp(-1.0, 1.0);
            data.push((v * i16::MAX as f32) as i16);
        }
        let chunk = PcmChunk {
            spec: self.spec,
            data,
        };
        if let Err(e) = stream.write_chunk(&chunk) {
            tracing::warn!(error = %e, "AirPlay PA write failed");
            self.stream = None;
        }
    }

    fn audio_flush(&mut self) {
        tracing::info!("AirPlay audio_flush");
    }
}

struct NullSession;
impl AudioSession for NullSession {
    fn audio_process(&mut self, _samples: &[f32]) {}
}

pub struct AirplayService {
    server: RaopServer,
}

impl AirplayService {
    pub async fn start(
        cfg: Arc<Config>,
        events: mpsc::Sender<AirplayEvent>,
        duck: Arc<AtomicBool>,
    ) -> CapResult<Self> {
        let shared = Arc::new(Shared {
            cfg: cfg.clone(),
            events,
            duck,
            volume_db: Mutex::new(0.0),
        });
        let handler = Arc::new(Handler { shared });
        let mut builder = RaopServer::builder()
            .name(cfg.airplay_name.clone())
            .port(cfg.airplay_port)
            .advertise_encryption([
                Ap1Encryption::None,
                Ap1Encryption::Rsa,
                Ap1Encryption::FairPlay,
            ]);
        if let Some(hwaddr) = read_hwaddr() {
            builder = builder.hwaddr(hwaddr);
        }
        let mut server = builder
            .build(handler)
            .map_err(|e| CapError::Config(format!("AirPlay server build: {e}")))?;
        server
            .start()
            .await
            .map_err(|e| CapError::Config(format!("AirPlay server start: {e}")))?;
        tracing::info!(name = %cfg.airplay_name, port = cfg.airplay_port, "AirPlay receiver started");
        Ok(Self { server })
    }

    pub async fn stop(mut self) {
        self.server.stop().await;
        tracing::info!("AirPlay receiver stopped");
    }
}

fn read_hwaddr() -> Option<Vec<u8>> {
    for iface in ["wlan0", "eth0"] {
        let path = format!("/sys/class/net/{iface}/address");
        let Ok(mac) = std::fs::read_to_string(path) else {
            continue;
        };
        let bytes: Result<Vec<u8>, _> = mac
            .trim()
            .split(':')
            .map(|b| u8::from_str_radix(b, 16))
            .collect();
        let Ok(bytes) = bytes else {
            continue;
        };
        if bytes.len() == 6 {
            tracing::debug!(iface, ?bytes, "AirPlay using interface hwaddr");
            return Some(bytes);
        }
    }
    None
}

/// Convert AirPlay volume dB (0..-144, -144 mute) to 0..100% for mus_volume.
pub fn volume_db_to_pct(db: f32) -> u32 {
    if db <= -144.0 {
        return 0;
    }
    // AirPlay reports 0.0 as max, -30.0 as very quiet. Map -30..0 -> 0..100.
    let pct = ((db + 30.0) / 30.0 * 100.0).round();
    pct.clamp(0.0, 100.0) as u32
}
