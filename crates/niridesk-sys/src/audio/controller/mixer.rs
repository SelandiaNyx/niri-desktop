//! Async mixer, stream-routing, and PipeWire clock-override methods for [`AudioController`].
//!
//! - **What this file owns**:
//!   - Sink/source volume and mute controls (`step_default_volume`, `set_sink_volume`,
//!     `toggle_default_mute`, `set_sink_mute`, `toggle_default_mic_mute`, `set_source_mute`,
//!     `set_source_volume`).
//!   - Default device switching and per-stream routing (`set_default_sink`, `set_default_source`,
//!     `set_sink_input_volume`, `set_sink_input_mute`, `move_sink_input_to_sink`,
//!     `next_sink_for_input`).
//!   - Runtime PipeWire clock override delegates (`set_pipewire_force_quantum`,
//!     `set_pipewire_force_rate`) backed by `clock::run_pw_metadata_set`.
//! - **Explicitly does NOT own**: Controller state definition (`mod.rs`), event subscription
//!   worker (`subscribe.rs`), `pw-metadata` parsing/execution (`clock.rs`), or blocking FFI
//!   calls (`pulse_ops.rs`).
//! - **Safety & ordering invariants**:
//!   - `step_default_volume` serializes concurrent key-repeat steps via `volume_step_lock` so
//!     read-modify-write steps do not clobber each other.
//!   - `set_default_sink` preserves the `libpulse` ordering: switch default sink first, refresh
//!     snapshot, move existing `sink_inputs` onto the new sink, then refresh snapshot again.

use super::AudioController;
use super::clock::run_pw_metadata_set;
use crate::audio::pulse_ops;
use crate::audio::{AudioError, SinkInfo};

impl AudioController {
    /// Step default output sink volume by `delta` percentage points, clamped to `0..=100%` (or `150%`).
    pub async fn step_default_volume(
        &self,
        delta: i16,
    ) -> Result<(u16, bool, Option<String>), AudioError> {
        let _step_guard = self.volume_step_lock.lock().await;
        let limit = i32::from(self.max_volume_percent());

        if let Ok(Ok((current_pct, muted))) =
            tokio::task::spawn_blocking(pulse_ops::get_default_sink_vol_mute).await
        {
            let target = (i32::from(current_pct) + i32::from(delta)).clamp(0, limit) as u16;
            self.set_sink_volume(None, target).await?;
            let mut guard = self.cache.write().await;
            if let Some(idx) = guard
                .sinks
                .iter()
                .position(|s| s.is_default)
                .or_else(|| (!guard.sinks.is_empty()).then_some(0))
            {
                guard.sinks[idx].volume_percent = target;
                guard.sinks[idx].muted = muted;
            }
            let label = guard.active_sink().map(|s| s.description.clone());
            return Ok((target, muted, label));
        }

        let snap = self.refresh_snapshot().await?;
        let current = snap
            .active_sink()
            .map_or(65_i32, |s| i32::from(s.volume_percent));
        let target = (current + i32::from(delta)).clamp(0, limit) as u16;
        self.set_sink_volume(None, target).await?;
        let muted = snap.active_sink().is_some_and(|s| s.muted);
        let label = snap.active_sink().map(|s| s.description.clone());
        Ok((target, muted, label))
    }

    pub async fn set_sink_volume(
        &self,
        sink_name: Option<&str>,
        percent: u16,
    ) -> Result<u16, AudioError> {
        let clamped = percent.min(self.max_volume_percent());
        let name_owned = sink_name.map(ToOwned::to_owned);
        tokio::task::spawn_blocking(move || {
            pulse_ops::set_sink_volume_blocking(name_owned.as_deref(), clamped)
        })
        .await
        .map_err(|e| AudioError::CommandFailed(e.to_string()))??;
        Ok(clamped)
    }

    pub async fn toggle_default_mute(&self) -> Result<(u16, bool, Option<String>), AudioError> {
        tokio::task::spawn_blocking(pulse_ops::toggle_default_sink_mute_blocking)
            .await
            .map_err(|e| AudioError::CommandFailed(e.to_string()))??;
        let snap = self.refresh_snapshot().await?;
        let vol = snap.active_sink().map_or(0, |s| s.volume_percent);
        let muted = snap.active_sink().is_some_and(|s| s.muted);
        let label = snap.active_sink().map(|s| s.description.clone());
        Ok((vol, muted, label))
    }

    pub async fn set_sink_mute(
        &self,
        sink_name: Option<&str>,
        muted: bool,
    ) -> Result<(), AudioError> {
        let name_owned = sink_name.map(ToOwned::to_owned);
        tokio::task::spawn_blocking(move || {
            pulse_ops::set_sink_mute_blocking(name_owned.as_deref(), muted)
        })
        .await
        .map_err(|e| AudioError::CommandFailed(e.to_string()))?
    }

    pub async fn toggle_default_mic_mute(&self) -> Result<bool, AudioError> {
        tokio::task::spawn_blocking(pulse_ops::toggle_default_source_mute_blocking)
            .await
            .map_err(|e| AudioError::CommandFailed(e.to_string()))??;
        let snap = self.refresh_snapshot().await?;
        Ok(snap.active_source().is_some_and(|s| s.muted))
    }

    pub async fn set_source_mute(
        &self,
        source_name: Option<&str>,
        muted: bool,
    ) -> Result<(), AudioError> {
        let name_owned = source_name.map(ToOwned::to_owned);
        tokio::task::spawn_blocking(move || {
            pulse_ops::set_source_mute_blocking(name_owned.as_deref(), muted)
        })
        .await
        .map_err(|e| AudioError::CommandFailed(e.to_string()))?
    }

    pub async fn set_source_volume(
        &self,
        source_name: Option<&str>,
        percent: u16,
    ) -> Result<u16, AudioError> {
        let clamped = percent.min(150);
        let name_owned = source_name.map(ToOwned::to_owned);
        tokio::task::spawn_blocking(move || {
            pulse_ops::set_source_volume_blocking(name_owned.as_deref(), clamped)
        })
        .await
        .map_err(|e| AudioError::CommandFailed(e.to_string()))??;
        Ok(clamped)
    }

    pub async fn set_default_sink(&self, sink_name: &str) -> Result<(), AudioError> {
        let name_owned = sink_name.to_string();
        tokio::task::spawn_blocking(move || pulse_ops::set_default_sink_blocking(&name_owned))
            .await
            .map_err(|e| AudioError::CommandFailed(e.to_string()))??;
        if let Ok(snap) = self.refresh_snapshot().await {
            for stream in &snap.sink_inputs {
                let _ = self.move_sink_input_to_sink(stream.index, sink_name).await;
            }
            let _ = self.refresh_snapshot().await;
        }
        Ok(())
    }

    pub async fn set_default_source(&self, source_name: &str) -> Result<(), AudioError> {
        let name_owned = source_name.to_string();
        tokio::task::spawn_blocking(move || pulse_ops::set_default_source_blocking(&name_owned))
            .await
            .map_err(|e| AudioError::CommandFailed(e.to_string()))?
    }

    pub async fn set_sink_input_volume(
        &self,
        stream_index: u32,
        percent: u16,
    ) -> Result<u16, AudioError> {
        let clamped = percent.min(self.max_volume_percent());
        tokio::task::spawn_blocking(move || {
            pulse_ops::set_sink_input_volume_blocking(stream_index, clamped)
        })
        .await
        .map_err(|e| AudioError::CommandFailed(e.to_string()))??;
        Ok(clamped)
    }

    pub async fn set_sink_input_mute(
        &self,
        stream_index: u32,
        muted: bool,
    ) -> Result<(), AudioError> {
        tokio::task::spawn_blocking(move || {
            pulse_ops::set_sink_input_mute_blocking(stream_index, muted)
        })
        .await
        .map_err(|e| AudioError::CommandFailed(e.to_string()))?
    }

    pub async fn move_sink_input_to_sink(
        &self,
        stream_index: u32,
        sink_name: &str,
    ) -> Result<(), AudioError> {
        let name_owned = sink_name.to_string();
        tokio::task::spawn_blocking(move || {
            pulse_ops::move_sink_input_blocking(stream_index, &name_owned)
        })
        .await
        .map_err(|e| AudioError::CommandFailed(e.to_string()))?
    }

    /// Return the next sink after `current_sink_index` in round-robin order, if multiple exist.
    pub fn next_sink_for_input(sinks: &[SinkInfo], current_sink_index: u32) -> Option<&SinkInfo> {
        if sinks.len() < 2 {
            return None;
        }
        let pos = sinks
            .iter()
            .position(|s| s.index == current_sink_index)
            .unwrap_or(0);
        let next = (pos + 1) % sinks.len();
        sinks.get(next).filter(|s| s.index != current_sink_index)
    }

    /// Override PipeWire's runtime `clock.force-quantum` (`None` resets to `0` / automatic).
    pub async fn set_pipewire_force_quantum(&self, quantum: Option<u32>) -> Result<(), AudioError> {
        let val = quantum.unwrap_or(0).to_string();
        run_pw_metadata_set("clock.force-quantum", &val).await
    }

    /// Override PipeWire's runtime `clock.force-rate` (`None` resets to `0` / automatic).
    pub async fn set_pipewire_force_rate(&self, rate_hz: Option<u32>) -> Result<(), AudioError> {
        let val = rate_hz.unwrap_or(0).to_string();
        run_pw_metadata_set("clock.force-rate", &val).await
    }
}
