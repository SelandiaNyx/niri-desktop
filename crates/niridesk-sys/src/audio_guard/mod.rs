//! Universal PipeWire / WirePlumber High-Rate USB & Gaming Audio XRUN Guard.
//!
//! Solves two universal Linux desktop audio crackle / XRUN traps without hardcoding any headset model:
//! 1. High-sample-rate USB ALSA playback sinks (`>= 96 kHz`, e.g. `192 kHz` or `384 kHz` USB DACs/headsets)
//!    shrink PipeWire's sample-counted default USB headroom (`512` samples = `10.67 ms` @ `48 kHz`)
//!    down to `2.67 ms` (`192 kHz`) or `1.33 ms` (`384 kHz`).
//! 2. Sets a universal `pipewire-pulse` minimum floor (`512/48000` = `10.67 ms`) so Wine/Proton/Wwise
//!    game clients never request fragile `128`/`256` buffers under shader compilation load.
//!
//! # Responsibilities
//! - `parse_render`: `pw-dump` / `pw-top` parsers, Bidi/control sanitization, and SPA-JSON renderers.
//! - `ops`: bounded subprocess probes, symlink-safe drop-in removal, and PipeWire reload orchestration.

mod ops;
mod parse_render;

#[cfg(test)]
mod tests;

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

pub use ops::{apply_audio_xrun_guard, probe_audio_xrun_guard_status, write_audio_xrun_guard_files_in};
pub use parse_render::{
    parse_pw_dump_high_rate_usb_sinks, parse_pw_top_xrun_errors,
    render_pipewire_pulse_wine_guard_conf, render_wireplumber_usb_guard_conf,
};

pub const WIREPLUMBER_USB_GUARD_REL: &str =
    "wireplumber/wireplumber.conf.d/51-niridesk-usb-audio-guard.conf";
pub const PIPEWIRE_PULSE_WINE_GUARD_REL: &str =
    "pipewire/pipewire-pulse.conf.d/51-niridesk-wine-audio.conf";

/// Detected high-sample-rate (`>= 96 kHz`) USB ALSA playback sink requiring proportional ALSA headroom.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UsbAudioSinkGuardInfo {
    pub node_name: String,
    pub display_name: String,
    pub hardware_rate_hz: u32,
    pub current_headroom: u32,
    pub current_period_size: u32,
    pub recommended_headroom: u32,
    pub recommended_period_size: u32,
    pub xrun_errors: u64,
}

impl UsbAudioSinkGuardInfo {
    /// Current ALSA headroom expressed in milliseconds at the device's hardware sample rate.
    pub fn current_headroom_ms(&self) -> f64 {
        f64::from(self.current_headroom) * 1000.0 / f64::from(self.hardware_rate_hz.max(1))
    }

    /// True when a `>= 96 kHz` USB sink has less than `8.0 ms` of ALSA headroom cushion.
    pub fn needs_headroom_guard(&self) -> bool {
        self.hardware_rate_hz >= 96_000 && self.current_headroom_ms() < 8.0
    }
}

/// Complete read-only snapshot of the universal audio XRUN protection state.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AudioGuardStatus {
    pub wireplumber_guard_installed: bool,
    pub pulse_wine_guard_installed: bool,
    pub wireplumber_conf_path: PathBuf,
    pub pipewire_pulse_conf_path: PathBuf,
    pub high_rate_usb_sinks: Vec<UsbAudioSinkGuardInfo>,
    pub total_usb_xruns: u64,
}

impl AudioGuardStatus {
    pub fn is_enabled(&self) -> bool {
        self.pulse_wine_guard_installed || self.wireplumber_guard_installed
    }

    pub fn has_underbuffered_high_rate_usb(&self) -> bool {
        self.high_rate_usb_sinks
            .iter()
            .any(UsbAudioSinkGuardInfo::needs_headroom_guard)
    }
}

/// Outcome returned after enabling or disabling the universal audio XRUN guard.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AudioGuardApplyOutcome {
    pub enabled: bool,
    pub targeted_usb_sinks: usize,
    pub wireplumber_conf_written: bool,
    pub pipewire_pulse_conf_written: bool,
    pub quantum_adjusted_from_256: bool,
    pub services_restarted: bool,
}

pub(super) fn xdg_config_home() -> PathBuf {
    crate::fs_safe::resolve_xdg_dir_private_fallback("XDG_CONFIG_HOME", ".config", "config")
}

pub fn default_wireplumber_usb_guard_path() -> PathBuf {
    xdg_config_home().join(WIREPLUMBER_USB_GUARD_REL)
}

pub fn default_pipewire_pulse_wine_guard_path() -> PathBuf {
    xdg_config_home().join(PIPEWIRE_PULSE_WINE_GUARD_REL)
}

/// Compute proportional `(api.alsa.headroom, api.alsa.period-size)` for high-sample-rate USB sinks,
/// preserving a consistent `~10.67 ms` headroom cushion (`512 @ 48 kHz` equivalent).
/// Returns `None` for standard `<= 48 kHz` sinks so their native low latency is never inflated.
pub const fn compute_usb_headroom_for_rate(rate_hz: u32) -> Option<(u32, u32)> {
    if rate_hz < 96_000 {
        None
    } else if rate_hz <= 176_400 {
        Some((1024, 512))
    } else if rate_hz <= 256_000 {
        Some((2048, 1024))
    } else {
        Some((4096, 2048))
    }
}
