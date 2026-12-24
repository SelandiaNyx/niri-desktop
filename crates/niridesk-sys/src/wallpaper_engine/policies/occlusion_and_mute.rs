//! Fullscreen/maximized output occlusion detector and smart audio mute policy evaluators.
//!
//! - **What this file owns**: `compute_output_occlusion`, `is_wallpaper_sink_input`, and
//!   `should_auto_mute_wallpaper`.
//! - **Robustness invariants**: Filters non-finite/negative `tile_size` values and clamps
//!   `window_size` so compositor layout glitches never spuriously freeze wallpapers.

use std::collections::HashMap;

use niridesk_ipc::PerfMode;

use crate::audio::SinkInputInfo;
use crate::niri::{NiriLiveState, NiriOutput};

/// Pure occlusion detector: returns `true` when Niri Overview is closed and an active workspace
/// window on `target_output` (or the focused output) covers `>= 92%` of the logical monitor area
/// (fullscreen or maximized `proportion 1.0` window).
pub fn compute_output_occlusion(
    live: &NiriLiveState,
    outputs: &HashMap<String, NiriOutput>,
    target_output: Option<&str>,
) -> bool {
    if live.overview_open || live.workspaces.is_empty() || live.windows.is_empty() {
        return false;
    }

    let resolved_output_name = target_output
        .map(ToOwned::to_owned)
        .or_else(|| live.focused_workspace().and_then(|ws| ws.output.clone()));

    let active_ws = live.workspaces.iter().find(|ws| {
        ws.is_active && (resolved_output_name.is_none() || ws.output == resolved_output_name)
    });
    let Some(ws) = active_ws else {
        return false;
    };

    let logical_dims = ws
        .output
        .as_deref()
        .and_then(|name| outputs.get(name))
        .and_then(|out| out.logical.as_ref())
        .map(|l| (f64::from(l.width), f64::from(l.height)));

    for win in live.windows.values() {
        if win.workspace_id != Some(ws.id) {
            continue;
        }
        let tile_w = win
            .layout
            .tile_size
            .first()
            .copied()
            .filter(|v| v.is_finite() && *v >= 0.0)
            .unwrap_or(0.0);
        let tile_h = win
            .layout
            .tile_size
            .get(1)
            .copied()
            .filter(|v| v.is_finite() && *v >= 0.0)
            .unwrap_or(0.0);
        let win_w = tile_w.max(f64::from(win.layout.window_size[0].max(0)));
        let win_h = tile_h.max(f64::from(win.layout.window_size[1].max(0)));

        if let Some((out_w, out_h)) = logical_dims
            && out_w > 0.0
            && out_h > 0.0
        {
            // Fullscreen (`100%`) or maximized single-column (`>= 92%` after gaps/rail)
            if win_w >= out_w * 0.92 && win_h >= out_h * 0.90 {
                return true;
            }
        } else if win_w >= 3400.0 && win_h >= 1900.0 {
            return true;
        }
    }

    false
}

/// Identify whether a PipeWire `SinkInputInfo` belongs to the wallpaper renderer itself.
pub fn is_wallpaper_sink_input(stream: &SinkInputInfo, wallpaper_pid: Option<u32>) -> bool {
    if let Some(wp_pid) = wallpaper_pid
        && wp_pid > 0
        && stream.pid == Some(wp_pid)
    {
        return true;
    }
    let app = stream.app_name.to_ascii_lowercase();
    let bin = stream
        .binary_name
        .as_deref()
        .unwrap_or("")
        .to_ascii_lowercase();
    app.contains("mpvpaper")
        || app.contains("wallpaperengine")
        || app.contains("niridesk-wallpaperd")
        || app.contains("wallpaperd")
        || bin.contains("mpvpaper")
        || bin.contains("linux-wallpaperengine")
        || bin.contains("niridesk-wallpaperd")
}

/// Pure smart-mute decision: returns `true` if wallpaper audio should be muted right now.
pub fn should_auto_mute_wallpaper(
    user_muted: bool,
    engine_auto_mute: bool,
    perf_mode: PerfMode,
    gaming_mute_wallpaper: bool,
    sink_inputs: &[SinkInputInfo],
    wallpaper_pid: Option<u32>,
) -> bool {
    if user_muted {
        return true;
    }
    if perf_mode == PerfMode::Gaming && gaming_mute_wallpaper {
        return true;
    }
    if engine_auto_mute {
        let other_playing = sink_inputs
            .iter()
            .any(|s| !s.corked && !s.muted && !is_wallpaper_sink_input(s, wallpaper_pid));
        if other_playing {
            return true;
        }
    }
    false
}
