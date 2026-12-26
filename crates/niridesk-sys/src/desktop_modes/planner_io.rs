//! Symlink-safe Undo snapshot persistence, pure IPC diff planning, and user state JSON sync.
//!
//! - **What this file owns**: `default_desktop_mode_snapshot_path`, load/save/clear helpers for
//!   `desktop-mode-snapshot.json`, `plan_desktop_mode_requests`, bounded JSON helpers, and
//!   `sync_state_files_for_target`.
//! - **Explicitly does NOT own**: Async IPC/D-Bus coordination (`orchestrator.rs`) or RGB sync.
//! - **Safety boundaries**: Enforces `64 KiB` bounded reads, `O_NOFOLLOW`, `0o600` atomic writes,
//!   and explicit refusal of symlink targets on load, save, and clear.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use niridesk_ipc::{DaemonRequest, PerfMode, ShellStateSnapshot};
use serde::{Deserialize, Serialize};

use super::profiles::{
    DESKTOP_MODE_SNAPSHOT_FILENAME, DESKTOP_MODE_SNAPSHOT_VERSION, DesktopModeSnapshot,
    DesktopModeTarget, sanitize_power_profile,
};
use crate::apps_and_store::{MigratedNightLightState, MigratedPerformanceState};
use crate::db::state_root_dir;
use crate::fs_safe::atomic_write_bytes_strict;

/// Hard upper bound when reading `desktop-mode-snapshot.json` (protects against corrupt huge files).
pub(super) const MAX_SNAPSHOT_FILE_BYTES: u64 = 64 * 1024;

/// Default state path: `$XDG_STATE_HOME/niridesk/desktop-mode-snapshot.json`.
pub fn default_desktop_mode_snapshot_path() -> PathBuf {
    state_root_dir().join(DESKTOP_MODE_SNAPSHOT_FILENAME)
}

/// Load the saved snapshot from disk, degrading safely to `None` on missing, symlinked,
/// oversized, wrong-version, or corrupt files.
pub fn load_desktop_mode_snapshot_from(path: &Path) -> Option<DesktopModeSnapshot> {
    let buf = crate::fs_safe::read_bytes_bounded_strict(
        path,
        MAX_SNAPSHOT_FILE_BYTES as usize,
        true,
    )
    .ok()?;
    let mut snap: DesktopModeSnapshot = serde_json::from_slice(&buf).ok()?;
    if snap.version != DESKTOP_MODE_SNAPSHOT_VERSION {
        return None;
    }
    snap.night_light_kelvin = snap.night_light_kelvin.clamp(2500, 6500);
    snap.power_profile = snap.power_profile.as_deref().and_then(sanitize_power_profile);
    Some(snap)
}

/// Load the active pre-mode snapshot from the default XDG state directory.
pub fn load_desktop_mode_snapshot() -> Option<DesktopModeSnapshot> {
    load_desktop_mode_snapshot_from(&default_desktop_mode_snapshot_path())
}

/// Persist `snap` atomically with `0o600` permissions and symlink rejection (`O_NOFOLLOW`).
pub fn save_desktop_mode_snapshot_to(path: &Path, snap: &DesktopModeSnapshot) -> io::Result<()> {
    let mut bytes = serde_json::to_vec_pretty(snap)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
    bytes.push(b'\n');
    atomic_write_bytes_strict(path, &bytes, 0o600, true)
}

/// Remove the snapshot file if it is a regular file (ignores `NotFound`, refuses symlinks).
pub fn clear_desktop_mode_snapshot_at(path: &Path) -> io::Result<()> {
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.file_type().is_symlink() => Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!("refusing to remove symlink snapshot {}", path.display()),
        )),
        Ok(_) => fs::remove_file(path),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(err) => Err(err),
    }
}

/// Plan the minimal ordered list of real [`DaemonRequest`] messages needed to transition
/// `current` to `target`.
///
/// Why diffing is mandatory: `niridesk-ipc` exposes toggle-only RPCs (`DoNotDisturbToggle`,
/// `IdleToggle`, `BarToggle`) rather than idempotent setters, so sending a toggle unconditionally
/// would *invert* a setting that already matched the target!
pub fn plan_desktop_mode_requests(
    current: &ShellStateSnapshot,
    current_night_light: Option<bool>,
    target: &DesktopModeTarget,
) -> Vec<DaemonRequest> {
    let mut reqs = Vec::with_capacity(6);

    if let Some(want_dnd) = target.dnd_enabled
        && current.dnd_enabled != want_dnd
    {
        reqs.push(DaemonRequest::DoNotDisturbToggle);
    }

    if let Some(want_idle) = target.idle_inhibit
        && current.idle_inhibited != want_idle
    {
        reqs.push(DaemonRequest::IdleToggle);
    }

    if let Some(want_visible) = target.rail_visible
        && current.rail_visible != want_visible
    {
        reqs.push(DaemonRequest::BarToggle);
    }

    let style_changed = target
        .rail_style
        .is_some_and(|want| want != current.rail_style);
    let telem_changed = target
        .rail_show_telemetry
        .is_some_and(|want| want != current.rail_show_telemetry);
    if style_changed || telem_changed {
        reqs.push(DaemonRequest::SetRailStyle {
            style: target.rail_style.unwrap_or(current.rail_style),
            show_telemetry: target.rail_show_telemetry,
        });
    }

    if let Some(want_nl) = target.night_light_enabled {
        let kelvin = if want_nl {
            target
                .night_light_kelvin
                .map(|k| u32::from(k.clamp(2500, 6500)))
        } else {
            None
        };
        if current_night_light != Some(want_nl) || (want_nl && kelvin.is_some()) {
            reqs.push(DaemonRequest::SetNightLight {
                enabled: want_nl,
                kelvin,
            });
        }
    }

    if let Some(want_perf) = target.perf_mode {
        let auto_changed = target.perf_auto.is_some_and(|want| want != current.perf_auto);
        if current.perf_mode != want_perf || auto_changed {
            reqs.push(DaemonRequest::PerfSet {
                mode: want_perf,
                auto_enabled: target.perf_auto,
            });
        }
    }

    reqs
}

pub(super) fn read_json_default_bounded<T: for<'de> Deserialize<'de> + Default>(path: &Path) -> T {
    crate::fs_safe::read_bytes_bounded_strict(path, MAX_SNAPSHOT_FILE_BYTES as usize, true)
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default()
}

pub(super) fn save_json_strict<T: Serialize>(path: &Path, value: &T) -> io::Result<()> {
    let mut bytes = serde_json::to_vec_pretty(value)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
    bytes.push(b'\n');
    atomic_write_bytes_strict(path, &bytes, 0o600, true)
}

pub(super) fn sync_state_files_for_target(
    state_dir: &Path,
    target: &DesktopModeTarget,
    warnings: &mut Vec<String>,
) {
    if let Some(want_nl) = target.night_light_enabled {
        let nl_path = state_dir.join("night-light.json");
        let mut nl: MigratedNightLightState = read_json_default_bounded(&nl_path);
        nl.enabled = want_nl;
        if let Some(k) = target.night_light_kelvin {
            nl.kelvin = k.clamp(2500, 6500);
        }
        if let Err(err) = save_json_strict(&nl_path, &nl) {
            warnings.push(format!("failed updating night-light.json: {err}"));
        }
    }

    if let Some(want_perf) = target.perf_mode {
        let perf_path = state_dir.join("performance.json");
        let mut perf: MigratedPerformanceState = read_json_default_bounded(&perf_path);
        perf.mode = want_perf.as_slug().to_string();
        if want_perf != PerfMode::Gaming {
            perf.work_mode = want_perf.as_slug().to_string();
        }
        if let Some(auto) = target.perf_auto {
            perf.auto_dynamic = auto;
        }
        if let Err(err) = save_json_strict(&perf_path, &perf) {
            warnings.push(format!("failed updating performance.json: {err}"));
        }
    }
}
