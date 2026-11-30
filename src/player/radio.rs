//! `RadioLane`: Jazz Groove internet radio worker.
//!
//! One thread owns the HTTP stream, Symphonia decoder and PulseAudio stream.
//! Commands arrive via a bounded channel and are checked between PCM chunks.
//! A lost connection is retried in the background without another voice
//! command. The lane is idle until `RadioCommand::Play` arrives.

use std::sync::Arc;
use std::sync::mpsc::{Receiver, SyncSender, TryRecvError, sync_channel};
use std::time::{Duration, Instant};

use symphonia::core::io::ReadOnlySource;

use crate::audio::decode::Decoder;
use crate::audio::pulse::PulseSimple;
use crate::config::Config;
use crate::error::{CapError, CapResult};
use crate::player::commands::{RadioChannel, RadioCommand};

const CHUNK_FRAMES: usize = 8192;
const RETRY_MIN: Duration = Duration::from_secs(2);
const RETRY_MAX: Duration = Duration::from_secs(30);
const POLL: Duration = Duration::from_millis(100);

#[derive(Debug)]
pub struct RadioHandle {
    tx: SyncSender<RadioCommand>,
    join: Option<std::thread::JoinHandle<()>>,
}

impl RadioHandle {
    pub fn send(&self, cmd: RadioCommand) {
        if let Err(e) = self.tx.try_send(cmd) {
            tracing::debug!(error = %e, "radio lane command rejected");
        }
    }

    pub fn shutdown(mut self) {
        let _ = self.tx.send(RadioCommand::Shutdown);
        if let Some(join) = self.join.take() {
            let _ = join.join();
        }
    }
}

/// Start the worker. It stays idle until the assistant selects a channel.
pub fn start(cfg: Arc<Config>) -> CapResult<RadioHandle> {
    let (tx, rx) = sync_channel::<RadioCommand>(8);
    let join = std::thread::Builder::new()
        .name("radio-lane".into())
        .spawn(move || run_worker(cfg, rx))
        .map_err(crate::error::CapError::other)?;
    Ok(RadioHandle {
        tx,
        join: Some(join),
    })
}

fn agent() -> ureq::Agent {
    let config = ureq::config::Config::builder()
        // Radio streams are open-ended: no global or per-call body deadline.
        .timeout_resolve(Some(Duration::from_secs(10)))
        .timeout_connect(Some(Duration::from_secs(10)))
        .timeout_recv_response(Some(Duration::from_secs(10)))
        // A stalled read ends this attempt so Stop stays responsive.
        .timeout_per_read(Some(Duration::from_secs(20)))
        .http_status_as_error(true)
        .build();
    ureq::Agent::new_with_config(config)
}

fn channel_url(cfg: &Config, channel: RadioChannel) -> &str {
    match channel {
        RadioChannel::Mix1 => &cfg.radio_jazz_mix1_url,
        RadioChannel::Mix2 => &cfg.radio_jazz_mix2_url,
        RadioChannel::Dreams => &cfg.radio_jazz_dreams_url,
        RadioChannel::Venice => &cfg.radio_venice_url,
    }
}

/// Symphonia uses the label extension as a probe hint. Jazz Groove serves
/// Mix 1/2 as MP3 and Dreams as ADTS AAC; Venice Classic Radio is MP3.
fn channel_label(channel: RadioChannel) -> String {
    let (name, ext) = match channel {
        RadioChannel::Mix1 => ("jazzgroove-mix1", "mp3"),
        RadioChannel::Mix2 => ("jazzgroove-mix2", "mp3"),
        RadioChannel::Dreams => ("jazzgroove-dreams", "aac"),
        RadioChannel::Venice => ("venice-classic", "mp3"),
    };
    format!("{name}.{ext}")
}

/// Apply one command. Returns false only for a shutdown request.
fn apply_command(cmd: RadioCommand, desired: &mut Option<RadioChannel>) -> bool {
    match cmd {
        RadioCommand::Play { channel } => {
            *desired = Some(channel);
            true
        }
        RadioCommand::Stop => {
            *desired = None;
            true
        }
        RadioCommand::Shutdown => false,
    }
}

enum StreamEnd {
    /// Server closed the stream; reconnect.
    Eof,
    /// A command was queued while playing.
    Command(RadioCommand),
    Failed(CapError),
}

fn next_command(rx: &Receiver<RadioCommand>) -> Option<RadioCommand> {
    match rx.try_recv() {
        Ok(cmd) => Some(cmd),
        Err(TryRecvError::Empty) => None,
        Err(TryRecvError::Disconnected) => Some(RadioCommand::Shutdown),
    }
}

/// Wait before reconnecting, applying commands issued during the pause.
/// Returns false on shutdown.
fn retry_wait(
    rx: &Receiver<RadioCommand>,
    desired: &mut Option<RadioChannel>,
    delay: Duration,
) -> bool {
    let deadline = Instant::now() + delay;
    loop {
        if let Some(cmd) = next_command(rx) {
            return apply_command(cmd, desired);
        }
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return true;
        }
        std::thread::sleep(left.min(POLL));
    }
}

/// Stream one connection until EOF, a command or a failure.
fn stream_once(
    cfg: &Config,
    agent: &ureq::Agent,
    channel: RadioChannel,
    rx: &Receiver<RadioCommand>,
) -> StreamEnd {
    let url = channel_url(cfg, channel);
    let response = match agent.get(url).call() {
        Ok(response) => response,
        Err(e) => {
            return StreamEnd::Failed(CapError::Other(format!(
                "radio {}: request failed: {e}",
                channel.key()
            )));
        }
    };
    let reader = response.into_body().into_reader();
    let label = channel_label(channel);
    let source = ReadOnlySource::new(reader);
    let mut decoder = match Decoder::open_source(Box::new(source), &label) {
        Ok(decoder) => decoder,
        Err(e) => return StreamEnd::Failed(e),
    };
    let spec = decoder.spec();
    let output = match PulseSimple::open(cfg, spec, "capsula-radio") {
        Ok(output) => output,
        Err(e) => return StreamEnd::Failed(e),
    };
    tracing::info!(
        channel = channel.key(),
        url = %url,
        rate = spec.rate,
        channels = spec.channels,
        "radio stream started"
    );

    loop {
        if let Some(cmd) = next_command(rx) {
            // Repeating the current channel is a no-op; the stream keeps
            // running instead of restarting at the current track boundary.
            let same_channel =
                matches!(cmd, RadioCommand::Play { channel: asked } if asked == channel);
            if !same_channel {
                return StreamEnd::Command(cmd);
            }
        }
        match decoder.next_chunk(CHUNK_FRAMES) {
            Ok(Some(chunk)) => {
                if let Err(e) = output.write_chunk(&chunk) {
                    return StreamEnd::Failed(e);
                }
            }
            Ok(None) => return StreamEnd::Eof,
            Err(e) => return StreamEnd::Failed(e),
        }
    }
}

fn run_worker(cfg: Arc<Config>, rx: Receiver<RadioCommand>) {
    let agent = agent();
    let mut desired: Option<RadioChannel> = None;
    let mut retry = RETRY_MIN;

    loop {
        if desired.is_none() {
            match rx.recv() {
                Ok(cmd) => {
                    if !apply_command(cmd, &mut desired) {
                        return;
                    }
                }
                Err(std::sync::mpsc::RecvError) => return,
            }
            retry = RETRY_MIN;
            if desired.is_none() {
                continue;
            }
        }

        let channel = desired.expect("checked above");
        match stream_once(&cfg, &agent, channel, &rx) {
            StreamEnd::Eof => {
                // A normal free-stream boundary or a server hangup. Brief
                // pause, then reconnect with the backoff reset.
                if !retry_wait(&rx, &mut desired, POLL) {
                    return;
                }
                retry = RETRY_MIN;
            }
            StreamEnd::Command(cmd) => {
                if !apply_command(cmd, &mut desired) {
                    return;
                }
                retry = RETRY_MIN;
            }
            StreamEnd::Failed(e) => {
                tracing::warn!(error = %e, "radio stream failed; retrying");
                if !retry_wait(&rx, &mut desired, retry) {
                    return;
                }
                retry = (retry * 2).min(RETRY_MAX);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn channel_urls_are_distinct() {
        let cfg = Config::default();
        let urls: Vec<_> = [
            RadioChannel::Mix1,
            RadioChannel::Mix2,
            RadioChannel::Dreams,
            RadioChannel::Venice,
        ]
        .into_iter()
        .map(|channel| channel_url(&cfg, channel))
        .collect();
        assert!(urls.iter().all(|url| url.starts_with("https://")));
        assert_eq!(urls.len(), 4);
        assert!(urls.iter().collect::<std::collections::HashSet<_>>().len() == 4);
    }

    #[test]
    fn channel_labels_match_the_served_codec() {
        assert_eq!(channel_label(RadioChannel::Mix1), "jazzgroove-mix1.mp3");
        assert_eq!(channel_label(RadioChannel::Mix2), "jazzgroove-mix2.mp3");
        assert_eq!(channel_label(RadioChannel::Dreams), "jazzgroove-dreams.aac");
        assert_eq!(channel_label(RadioChannel::Venice), "venice-classic.mp3");
    }
}
