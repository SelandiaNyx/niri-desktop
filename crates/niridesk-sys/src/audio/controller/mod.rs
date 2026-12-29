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
    pub profiles: crate::audio_profiles::CardProfiles,
    overamp_enabled: Arc<AtomicBool>,
    cache: Arc<RwLock<AudioSnapshot>>,
    mixer_lock: Arc<Mutex<()>>,
    revision: Arc<AtomicU64>,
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
        let mixer_lock = Arc::new(Mutex::new(()));
        Self {
            clock: super::quantum::ClockSession::default(),
            profiles: crate::audio_profiles::CardProfiles::new(mixer_lock.clone()),
            overamp_enabled: Arc::new(AtomicBool::new(overamp_enabled)),
            cache: Arc::new(RwLock::new(AudioSnapshot {
                overamp_enabled,
                ..AudioSnapshot::default()
            })),
            mixer_lock,
            revision: Arc::new(AtomicU64::new(0)),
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

    fn next_revision(&self) -> u64 {
        self.revision.fetch_add(1, Ordering::AcqRel).wrapping_add(1)
    }

    /// A late inventory response may not erase a newer command readback.
    /// Failed inventory explicitly invalidates all previous device handles.
    pub(in crate::audio) async fn publish(
        &self,
        ticket: u64,
        result: Result<AudioSnapshot, AudioError>,
    ) -> Result<AudioSnapshot, AudioError> {
        let mut cache = self.cache.write().await;
        if ticket < cache.routes.revision {
            return Ok(cache.clone());
        }
        let error = match result {
            Ok(snapshot) => {
                *cache = snapshot;
                None
            }
            Err(err) => {
                *cache = AudioSnapshot::default();
                Some(err)
            }
        };
        cache.routes.revision = ticket;
        cache.overamp_enabled = self.is_overamp_enabled();
        if let Some(err) = error {
            return Err(err);
        }
        Ok(cache.clone())
    }

    /// Query PipeWire-Pulse directly via `libpulse` FFI, updating the cache.
    pub async fn refresh_snapshot(&self) -> Result<AudioSnapshot, AudioError> {
        let ticket = self.next_revision();
        let overamp = self.is_overamp_enabled();
        let result =
            tokio::task::spawn_blocking(move || pulse_ops::query_snapshot_blocking(overamp))
                .await
                .map_err(|e| AudioError::CommandFailed(e.to_string()))
                .and_then(|r| r);
        self.publish(ticket, result).await
    }
}
