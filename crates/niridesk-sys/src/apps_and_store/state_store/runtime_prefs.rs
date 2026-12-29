//! Performance, power, and night-light JSON state schemas (`performance.json`, `power.json`,
//! `night-light.json`) for `apps_and_store::state_store`.
//!
//! - **What this file owns**: `MigratedPerformanceState` (+ `resolved_perf_mode` /
//!   `resolved_work_mode`), `MigratedPowerState`, `MigratedNightLightState`, and their typed
//!   serde defaults.
//! - **Explicitly does NOT own**: Filesystem I/O (`loader.rs`), runtime PPD/VRR
//!   switching (`niridesk-shell`), or night-light color temperature actuation.
//! - **Safety & degradation invariants**: Unknown mode slugs fall back cleanly to
//!   `PerfMode::Balanced`; missing JSON fields fall back to conservative defaults.

use niridesk_ipc::PerfMode;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MigratedPerformanceState {
    #[serde(default)]
    pub mode: String,
    #[serde(default)]
    pub work_mode: String,
    /// Opt-in only. An old file without this field does not authorize automatic holds.
    #[serde(default)]
    pub auto_dynamic: bool,
    /// Legacy field only. The compositor does not report the previous VRR policy.
    #[serde(default = "default_true")]
    pub gaming_vrr: bool,
    /// Legacy round-trip field only. Performance modes never touch the global audio buffer.
    #[serde(default)]
    pub gaming_low_latency_audio: bool,
    #[serde(default = "default_true")]
    pub gaming_auto_dnd: bool,
    #[serde(default = "default_true")]
    pub gaming_mute_wallpaper: bool,
    #[serde(default = "default_true")]
    pub gaming_pause_wallpaper: bool,
    #[serde(default)]
    pub custom_game_app_ids: Vec<String>,
}

fn default_true() -> bool {
    true
}

impl Default for MigratedPerformanceState {
    fn default() -> Self {
        Self {
            mode: "balanced".into(),
            work_mode: "balanced".into(),
            auto_dynamic: false,
            gaming_vrr: true,
            gaming_low_latency_audio: false,
            gaming_auto_dnd: true,
            gaming_mute_wallpaper: true,
            gaming_pause_wallpaper: true,
            custom_game_app_ids: Vec::new(),
        }
    }
}

impl MigratedPerformanceState {
    pub fn resolved_perf_mode(&self) -> PerfMode {
        // Some older profiles only recorded their manual work mode.
        // Never infer that automatic game switching was enabled.
        if self.mode.is_empty() {
            return self.resolved_work_mode();
        }
        PerfMode::from_slug(&self.mode).unwrap_or(PerfMode::Balanced)
    }

    pub fn resolved_work_mode(&self) -> PerfMode {
        PerfMode::from_slug(&self.work_mode).unwrap_or(PerfMode::Balanced)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct MigratedPowerState {
    #[serde(default = "default_lock_min")]
    pub lock_minutes: u32,
    #[serde(default = "default_screen_min")]
    pub screen_minutes: u32,
    #[serde(default = "default_suspend_min")]
    pub suspend_minutes: u32,
}

fn default_lock_min() -> u32 {
    10
}
fn default_screen_min() -> u32 {
    15
}
fn default_suspend_min() -> u32 {
    30
}

impl Default for MigratedPowerState {
    fn default() -> Self {
        Self {
            lock_minutes: 10,
            screen_minutes: 15,
            suspend_minutes: 30,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct MigratedNightLightState {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default = "default_kelvin")]
    pub kelvin: u16,
    #[serde(default)]
    pub schedule: bool,
    #[serde(default = "default_start_hour")]
    pub start_hour: u8,
    #[serde(default = "default_end_hour")]
    pub end_hour: u8,
}

fn default_kelvin() -> u16 {
    4200
}
fn default_start_hour() -> u8 {
    21
}
fn default_end_hour() -> u8 {
    7
}

impl Default for MigratedNightLightState {
    fn default() -> Self {
        Self {
            enabled: false,
            kelvin: 4200,
            schedule: false,
            start_hour: 21,
            end_hour: 7,
        }
    }
}
