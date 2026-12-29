//! Event-driven audio controller. Mixer snapshots are backed by libpulse.
//! Keep a per-window clock receipt across page changes, but never launch a
//! metadata client on volume-key repeats, a device refresh or subscription.
//! Blocking library calls execute on workers. No persistence here.

mod mixer;
mod subscribe;

#[cfg(test)]
mod test_parsers;

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use tokio::sync::{Mutex, RwLock, watch};

#[cfg(test)]
pub(super) use test_parsers::{
    parse_average_volume_percent, parse_pactl_percent, parse_sinks_json,
};

use super::pulse_ops;
use super::{AudioError, AudioSnapshot};

/// Event-driven PipeWire / PulseAudio controller backed by native `libpulse` FFI.
#[derive(Clone)]
pub struct AudioController {
    pub clock: super::quantum::ClockSession,
    overamp_enabled: Arc<AtomicBool>,
    cache: Arc<RwLock<AudioSnapshot>>,
    volume_step_lock: Arc<Mutex<()>>,
    next_sub_epoch: Arc<AtomicU64>,
    sub_epoch_tx: watch::Sender<u64>,
}

impl Default for AudioController {
    fn default() -> Self {
        Self::new(false)
    }
}

impl AudioController {
    /// Create a controller with the given initial over-amplification (150% ceiling) setting.
    pub fn new(overamp_enabled: bool) -> Self {
        let (sub_epoch_tx, _) = watch::channel(0_u64);
        Self {
            clock: super::quantum::ClockSession::default(),
            overamp_enabled: Arc::new(AtomicBool::new(overamp_enabled)),
            cache: Arc::new(RwLock::new(AudioSnapshot {
                overamp_enabled,
                ..AudioSnapshot::default()
            })),
            volume_step_lock: Arc::new(Mutex::new(())),
            next_sub_epoch: Arc::new(AtomicU64::new(0)),
            sub_epoch_tx,
        }
    }

    /// Return the active volume ceiling (`150` when over-amplification is enabled, else `100`).
    pub fn max_volume_percent(&self) -> u16 {
        if self.overamp_enabled.load(Ordering::Relaxed) {
            150
        } else {
            100
        }
    }

    /// Return whether over-amplification (up to 150%) is currently enabled.
    pub fn is_overamp_enabled(&self) -> bool {
        self.overamp_enabled.load(Ordering::Relaxed)
    }

    /// Toggle whether sink/stream volume writes may exceed 100% up to 150%.
    pub fn set_overamp_enabled(&self, enabled: bool) {
        self.overamp_enabled.store(enabled, Ordering::Relaxed);
    }

    /// Return a clone of the last cached [`AudioSnapshot`] with the live `overamp_enabled` flag.
    pub async fn cached_snapshot(&self) -> AudioSnapshot {
        let mut snap = self.cache.read().await.clone();
        snap.overamp_enabled = self.is_overamp_enabled();
        snap
    }

    /// Query PipeWire-Pulse directly via `libpulse` FFI, updating the cache.
    pub async fn refresh_snapshot(&self) -> Result<AudioSnapshot, AudioError> {
        let overamp = self.is_overamp_enabled();
        let snapshot =
            tokio::task::spawn_blocking(move || pulse_ops::query_snapshot_blocking(overamp))
                .await
                .map_err(|e| AudioError::CommandFailed(e.to_string()))??;
        *self.cache.write().await = snapshot.clone();
        Ok(snapshot)
    }
}
