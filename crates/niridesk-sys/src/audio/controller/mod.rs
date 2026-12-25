//! Async Tokio [`AudioController`] facade and submodule exports for native `libpulse` audio control.
//!
//! - **What this module owns**:
//!   - [`AudioController`] state container (`overamp_enabled`, snapshot cache, volume-step mutex,
//!     and subscription epoch watch channel) plus core constructors, accessors, and `refresh_snapshot`.
//!   - Re-exports from [`clock`] (`query_pipewire_clock_settings`, `parse_pw_metadata_settings`,
//!     `is_relevant_pactl_event`) and `#[cfg(test)]` legacy parsers in `test_parsers`.
//!   - Submodules: [`mixer`] (sink/source/stream mutations & PipeWire clock setters),
//!     [`subscribe`] (zero-polling `pa_context_subscribe` worker with coalescing & teardown),
//!     [`clock`] (`pw-metadata` helpers & event filtering).
//! - **Explicitly does NOT own**: Raw `libpulse` C ABI (`pulse_ffi.rs`), `PulseSession`
//!   (`pulse_client/`), blocking FFI ops (`pulse_ops.rs`), or persistent anti-XRUN drop-ins
//!   (`audio_guard.rs`).
//! - **Safety & degradation invariants**: Every blocking `libpulse` op runs on `spawn_blocking`;
//!   failed `pw-metadata` queries fall back to `PipeWireClockSettings::default()`; subscription
//!   workers always join cleanly on supersede or receiver drop.

mod clock;
mod mixer;
mod subscribe;

#[cfg(test)]
mod test_parsers;

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use tokio::sync::{Mutex, RwLock, watch};

pub use clock::{
    is_relevant_pactl_event, parse_pw_metadata_settings, query_pipewire_clock_settings,
};
#[cfg(test)]
pub(super) use test_parsers::{
    parse_average_volume_percent, parse_pactl_percent, parse_sinks_json,
};

use super::pulse_ops;
use super::{AudioError, AudioSnapshot};

/// Event-driven PipeWire / PulseAudio controller backed by native `libpulse` FFI.
#[derive(Clone)]
pub struct AudioController {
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

    /// Query PipeWire-Pulse directly via `libpulse` FFI and `pw-metadata`, updating the cache.
    pub async fn refresh_snapshot(&self) -> Result<AudioSnapshot, AudioError> {
        let overamp = self.is_overamp_enabled();
        let (snap_res, clock) = tokio::join!(
            tokio::task::spawn_blocking(move || pulse_ops::query_snapshot_blocking(overamp)),
            query_pipewire_clock_settings(),
        );
        let mut snapshot = snap_res.map_err(|e| AudioError::CommandFailed(e.to_string()))??;
        snapshot.clock = clock;
        *self.cache.write().await = snapshot.clone();
        Ok(snapshot)
    }
}
