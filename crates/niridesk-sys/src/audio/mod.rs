//! Event-driven PipeWire / PulseAudio mixer facade and shared data models (`AudioSnapshot`, `AudioError`).
//!
//! Uses native `libpulse.so` C FFI (`pulse_ffi`, `pulse_client`, `pulse_ops`) for all sinks,
//! sources, per-app `sink-inputs`, cards, and event subscriptions (zero `pactl` subprocess spawns
//! in Wave C-3), plus `pw-metadata` in `controller` for PipeWire clock quantum/rate overrides.
//! Does NOT own persistent WirePlumber/PipeWire-Pulse anti-XRUN configs (`audio_guard.rs`) or MPRIS (`dbus_services.rs`).
//! Degradation invariant: failed queries return `AudioError` without panicking or corrupting cached snapshots.

pub(crate) mod controller;
pub(crate) mod pulse_client;
pub(crate) mod pulse_ffi;
pub(crate) mod pulse_ops;

#[cfg(test)]
mod tests;

use std::ffi::CStr;

use serde::{Deserialize, Serialize};
use thiserror::Error;

pub use controller::{
    AudioController, is_relevant_pactl_event, parse_pw_metadata_settings,
    query_pipewire_clock_settings,
};

/// Return the linked runtime `libpulse.so` version string (e.g. `"17.0.0"`).
pub fn pulse_library_version() -> String {
    // SAFETY: `pa_get_library_version` takes no arguments and returns a static NUL-terminated C string.
    let ptr = unsafe { pulse_ffi::pa_get_library_version() };
    if ptr.is_null() {
        return String::from("unknown");
    }
    // SAFETY: Non-null static string from `libpulse`.
    let raw = unsafe { CStr::from_ptr(ptr) }.to_string_lossy();
    pulse_client::sanitize_audio_text(&raw, pulse_client::MAX_AUDIO_META_CHARS)
        .unwrap_or_else(|| String::from("unknown"))
}

#[derive(Debug, Error)]
pub enum AudioError {
    #[error("audio process I/O error: {0}")]
    Io(#[from] std::io::Error),

    #[error("audio JSON parse error: {0}")]
    Json(#[from] serde_json::Error),

    #[error("audio command failed: {0}")]
    CommandFailed(String),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SinkInfo {
    pub index: u32,
    pub name: String,
    pub description: String,
    pub volume_percent: u16,
    pub muted: bool,
    pub is_default: bool,
    pub icon_name: Option<String>,
    pub active_port: Option<String>,
    pub state: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SourceInfo {
    pub index: u32,
    pub name: String,
    pub description: String,
    pub volume_percent: u16,
    pub muted: bool,
    pub is_default: bool,
    pub is_monitor: bool,
    pub icon_name: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SinkInputInfo {
    pub index: u32,
    pub sink_index: u32,
    pub app_name: String,
    pub binary_name: Option<String>,
    pub media_name: Option<String>,
    pub icon_name: Option<String>,
    pub pid: Option<u32>,
    pub volume_percent: u16,
    pub muted: bool,
    pub corked: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PipeWireClockSettings {
    pub quantum: Option<u32>,
    pub force_quantum: Option<u32>,
    pub rate: Option<u32>,
    pub force_rate: Option<u32>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AudioSnapshot {
    pub server_name: String,
    pub default_sink: Option<String>,
    pub default_source: Option<String>,
    pub sinks: Vec<SinkInfo>,
    pub sources: Vec<SourceInfo>,
    pub sink_inputs: Vec<SinkInputInfo>,
    pub overamp_enabled: bool,
    pub clock: PipeWireClockSettings,
}

impl AudioSnapshot {
    pub fn active_sink(&self) -> Option<&SinkInfo> {
        self.sinks
            .iter()
            .find(|s| s.is_default)
            .or_else(|| self.sinks.first())
    }

    pub fn active_source(&self) -> Option<&SourceInfo> {
        self.sources
            .iter()
            .find(|s| s.is_default && !s.is_monitor)
            .or_else(|| self.sources.iter().find(|s| !s.is_monitor))
            .or_else(|| self.sources.first())
    }
}
