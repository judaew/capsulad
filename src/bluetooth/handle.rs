//! Cloneable Bluetooth command handle. `BluezService` owns the receiver and
//! lifecycle; callers cannot send internal A2DP/shutdown commands. no custom IPC.

use std::time::Duration;

use tokio::sync::{mpsc, oneshot};

use crate::bluetooth::avrcp::AvrcpCommand;
use crate::bluetooth::{AssistantPauseState, BtCommand, BtInternalCommand, BtServiceCommand};

#[derive(Clone, Debug)]
pub struct BtHandle {
    tx: mpsc::Sender<BtServiceCommand>,
}

impl BtHandle {
    pub(crate) fn new(tx: mpsc::Sender<BtServiceCommand>) -> Self {
        BtHandle { tx }
    }

    pub async fn send(&self, cmd: BtCommand) -> Result<(), String> {
        self.tx
            .send(BtServiceCommand::Public(cmd))
            .await
            .map_err(|e| e.to_string())
    }

    pub fn try_send(&self, cmd: BtCommand) -> Result<(), String> {
        self.tx
            .try_send(BtServiceCommand::Public(cmd))
            .map_err(|e| e.to_string())
    }

    pub async fn pairing_on(&self, timeout: Duration) -> Result<(), String> {
        self.send(BtCommand::PairingOn { timeout }).await
    }

    pub async fn pairing_off(&self) -> Result<(), String> {
        self.send(BtCommand::PairingOff).await
    }

    pub async fn media(&self, cmd: AvrcpCommand) -> Result<(), String> {
        self.send(BtCommand::Media(cmd)).await
    }

    pub async fn set_volume(&self, pct: u32) -> Result<(), String> {
        self.send(BtCommand::SetVolume { pct }).await
    }

    pub fn try_set_volume(&self, pct: u32) -> Result<(), String> {
        self.try_send(BtCommand::SetVolume { pct })
    }

    pub async fn assistant_pause(
        &self,
        reply: oneshot::Sender<AssistantPauseState>,
    ) -> Result<(), String> {
        self.tx
            .send(BtServiceCommand::Internal(
                BtInternalCommand::AssistantPause { reply },
            ))
            .await
            .map_err(|e| e.to_string())
    }

    pub async fn assistant_resume(&self, was_playing: bool) -> Result<(), String> {
        self.tx
            .send(BtServiceCommand::Internal(
                BtInternalCommand::AssistantResume { was_playing },
            ))
            .await
            .map_err(|e| e.to_string())
    }

    /// Internal shutdown; public callers use this wrapper, not `BtCommand`.
    pub async fn shutdown(&self) -> Result<(), String> {
        self.tx
            .send(BtServiceCommand::Internal(BtInternalCommand::Shutdown))
            .await
            .map_err(|e| e.to_string())
    }
}
