//! Fault-isolated quiet-hours DND schedule persistence (`dnd_schedule.json`).
//!
//! - **What this file owns**: [`DndScheduleConfig`], midnight wrap-around evaluation, and bounded
//!   load / atomic `0o600` save helpers.
//! - **Explicitly does NOT touch**: Notification rules SQLite rows or daemon UI timers.

use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::db::state_root_dir;
use crate::system_ops::{SystemOpsError, atomic_write_file};

pub(super) const MAX_DND_SCHEDULE_BYTES: u64 = 64 * 1024;

fn default_quiet_start_min() -> u16 {
    23 * 60
}

fn default_quiet_end_min() -> u16 {
    8 * 60
}

/// Fault-isolated quiet-hours schedule configuration persisted in `dnd_schedule.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DndScheduleConfig {
    #[serde(default)]
    pub quiet_hours_enabled: bool,
    /// Daily start time as minutes past midnight in `[0, 1439]` (default `23:00` = `1380`).
    #[serde(default = "default_quiet_start_min")]
    pub start_minute: u16,
    /// Daily end time as minutes past midnight in `[0, 1439]` (default `08:00` = `480`).
    #[serde(default = "default_quiet_end_min")]
    pub end_minute: u16,
}

impl Default for DndScheduleConfig {
    fn default() -> Self {
        Self {
            quiet_hours_enabled: false,
            start_minute: default_quiet_start_min(),
            end_minute: default_quiet_end_min(),
        }
    }
}

impl DndScheduleConfig {
    /// Clamp minute fields into `[0, 1439]`.
    pub fn sanitized(mut self) -> Self {
        self.start_minute = self.start_minute.min(1439);
        self.end_minute = self.end_minute.min(1439);
        self
    }

    /// Return `true` when `minute_of_day` falls inside the active quiet-hours window.
    ///
    /// Properly handles midnight wrap-around (`start_minute > end_minute`, e.g. `23:00..08:00`).
    /// Zero-length windows (`start_minute == end_minute`) evaluate to `false`.
    pub fn is_quiet_at_minute(&self, minute_of_day: u16) -> bool {
        if !self.quiet_hours_enabled {
            return false;
        }
        let m = minute_of_day % 1440;
        let s = self.start_minute.min(1439);
        let e = self.end_minute.min(1439);
        if s == e {
            false
        } else if s < e {
            m >= s && m < e
        } else {
            m >= s || m < e
        }
    }
}

/// Default path for the fault-isolated quiet-hours configuration file.
pub fn default_dnd_schedule_path() -> PathBuf {
    state_root_dir().join("dnd_schedule.json")
}

/// Load [`DndScheduleConfig`] from `path`, safely degrading to defaults on missing, unreadable,
/// oversized, or corrupt JSON files.
pub fn load_dnd_schedule_from(path: &Path) -> DndScheduleConfig {
    let Ok(meta) = fs::metadata(path) else {
        return DndScheduleConfig::default();
    };
    if !meta.is_file() || meta.len() > MAX_DND_SCHEDULE_BYTES {
        return DndScheduleConfig::default();
    }
    let Ok(bytes) = fs::read(path) else {
        return DndScheduleConfig::default();
    };
    serde_json::from_slice::<DndScheduleConfig>(&bytes)
        .map(DndScheduleConfig::sanitized)
        .unwrap_or_default()
}

/// Atomically persist [`DndScheduleConfig`] to `path` with owner-only `0600` permissions.
pub fn save_dnd_schedule_to(path: &Path, cfg: &DndScheduleConfig) -> Result<(), SystemOpsError> {
    let clean = cfg.clone().sanitized();
    let mut bytes = serde_json::to_vec_pretty(&clean)?;
    bytes.push(b'\n');
    atomic_write_file(path, &bytes, 0o600)?;
    Ok(())
}
