//! `GestureSource`: recognition output + injection + broadcast fan-out.
//!
//! `touch` still recognizes gestures only; policy lives in `GestureRouter` and
//! higher layers. This is in-crate `tokio::sync::broadcast`, no custom IPC.

use std::sync::{Arc, Mutex};

use crate::config::Config;
use crate::touch::contact::RawEvent;
use crate::touch::device::{TouchPipeline, TouchStreamEvent, feed_raw_events};
use crate::touch::gestures::Gesture;
use crate::touch::transform::Axes;

pub const GESTURE_BROADCAST_CAPACITY: usize = 64;

#[derive(Clone, Debug)]
pub struct GestureSource {
    tx: tokio::sync::broadcast::Sender<Gesture>,
    /// Independent pipeline for programmatic raw-event injection.
    pipeline: Arc<Mutex<TouchPipeline>>,
}

impl GestureSource {
    pub fn new() -> Self {
        Self::with_capacity(GESTURE_BROADCAST_CAPACITY)
    }

    pub fn with_capacity(capacity: usize) -> Self {
        let (tx, _rx) = tokio::sync::broadcast::channel(capacity.max(1));
        GestureSource {
            tx,
            pipeline: Arc::new(Mutex::new(TouchPipeline::new(&Config::default(), None))),
        }
    }

    pub fn with_config(cfg: &Config, axes: Option<Axes>) -> Self {
        let (tx, _rx) = tokio::sync::broadcast::channel(GESTURE_BROADCAST_CAPACITY);
        GestureSource {
            tx,
            pipeline: Arc::new(Mutex::new(TouchPipeline::new(cfg, axes))),
        }
    }

    /// `broadcast` receiver. `Lagged` is possible; capacity is `capacity.max(1)`.
    pub fn subscribe(&self) -> tokio::sync::broadcast::Receiver<Gesture> {
        self.tx.subscribe()
    }

    pub fn receiver_count(&self) -> usize {
        self.tx.receiver_count()
    }

    /// Publish a gesture to all current subscribers. No subscribers is not an error.
    pub fn emit(
        &self,
        g: Gesture,
    ) -> Result<usize, tokio::sync::broadcast::error::SendError<Gesture>> {
        self.tx.send(g).or(Ok(0))
    }

    /// Programmatic injection without editing evdev readers.
    pub fn inject(
        &self,
        g: Gesture,
    ) -> Result<usize, tokio::sync::broadcast::error::SendError<Gesture>> {
        self.emit(g)
    }

    /// Feed raw Linux input events into this source's independent `TouchPipeline`.
    /// Emits recognized `Gesture`s to subscribers; `Mic` events are ignored here.
    pub fn feed_raw(&self, events: &[RawEvent]) -> Vec<Gesture> {
        let mut pipeline = self.pipeline.lock().unwrap_or_else(|e| e.into_inner());
        let stream = feed_raw_events(&mut pipeline, events);
        drop(pipeline);
        stream
            .into_iter()
            .filter_map(|ev| match ev {
                TouchStreamEvent::Gesture(g) => {
                    let _ = self.emit(g);
                    Some(g)
                }
                TouchStreamEvent::Mic(_) | TouchStreamEvent::DeviceLost(_) => None,
            })
            .collect()
    }

    /// `feed_raw_events` compatible convenience.
    pub fn feed_raw_events(&self, events: &[RawEvent]) -> Vec<Gesture> {
        self.feed_raw(events)
    }
}

impl Default for GestureSource {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn emits_to_all_subscribers_and_injection() {
        let source = GestureSource::new();
        let mut a = source.subscribe();
        let mut b = source.subscribe();
        source.emit(Gesture::Tap).unwrap();
        source.inject(Gesture::DoubleTap).unwrap();
        assert!(matches!(a.try_recv(), Ok(Gesture::Tap)));
        assert!(matches!(a.try_recv(), Ok(Gesture::DoubleTap)));
        assert!(matches!(b.try_recv(), Ok(Gesture::Tap)));
        assert!(matches!(b.try_recv(), Ok(Gesture::DoubleTap)));
    }

    #[test]
    fn no_subscriber_is_not_fatal() {
        let source = GestureSource::new();
        assert_eq!(source.emit(Gesture::Tap).unwrap(), 0);
    }
}
