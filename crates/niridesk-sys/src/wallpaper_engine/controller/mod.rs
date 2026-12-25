//! Stateful wallpaper backend controller orchestrating native `niridesk-stage` (static GPU
//! backdrops) and native `niridesk-wallpaperd` NDJSON IPC (live video with EGL/GLES 3.2 crossfade),
//! pause/resume on fullscreen/gaming/lock, smart PipeWire mute sync, and playlist rotation.
//!
//! ## Submodules
//! - `session_proxies`: thin `stage_*` / `wallpaperd_*` session delegation and lifecycle polling.
//! - `dispatch`: per-output wallpaper dispatch (`NativeStage`, `NativeWallpaperd`, GTK4 crossfade,
//!   static preview fallback) and live display propagation preserving gaming smart-mute state.
//! - `policies_sync`: manual/lock/smart pause sync (strictly honoring `screen_locked`), PipeWire
//!   smart mute sync, and playlist scheduler delegation.
//!
//! - **Explicitly does NOT own**: `niridesk-wallpaperd` wire/spawn mechanics (`wallpaperd_client.rs`),
//!   `wallpaper.json` schema (`state.rs`), library scanning (`scanner.rs`), or occlusion/mute math
//!   (`policies/`).
//! - **Fault-isolation & safety boundaries**: Never hardcodes display connector names; zero AUR
//!   subprocess fallbacks (`mpvpaper` / `linux-wallpaperengine` retired in Wave C-1).

mod dispatch;
mod policies_sync;
mod session_proxies;

#[cfg(test)]
use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use super::policies::PlaylistScheduler;
use super::stage_client::StageSession;
use super::state::{WallpaperSelectionEntry, WallpaperStateFile};
use super::wallpaperd_client::WallpaperdSession;
use super::{WallpaperError, reap_stale_managed_renderer_pid};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum WallpaperRenderAction {
    /// Static image handled natively by `niridesk-shell` GTK4 GPU crossfade surface (`0` child procs).
    NativeGtkCrossfade { image_path: PathBuf },
    /// Static `.png`/`.jpg`/`.jpeg`/`.webp` image rendered by zero-GTK `niridesk-stage`
    /// (allowing `niridesk-shell` to reclaim GTK4's 4K wallpaper DMA-BUF).
    NativeStage { pid: u32, image_path: PathBuf },
    /// Live video rendered natively by `niridesk-wallpaperd` (libmpv + EGL/GLES 3.2 GPU crossfade).
    NativeWallpaperd {
        pid: u32,
        video_path: PathBuf,
        backdrop_fallback: Option<PathBuf>,
    },
    /// Clean fallback to preview image when `niridesk-wallpaperd` is absent or a preview is missing.
    FallbackPreview {
        preview_path: Option<PathBuf>,
        missing_backend: String,
        status_zh: String,
        status_en: String,
        install_hint_command: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WallpaperPauseState {
    pub paused: bool,
    pub manual_paused: bool,
    pub auto_pause_reasons: Vec<String>,
    pub renderer_pid: Option<u32>,
}

/// Probe `/sys/class/drm/card*-*/status` for the first connected output connector name
/// (e.g. `eDP-1`, `DP-1`, `HDMI-A-1`) without hardcoding any connector.
#[cfg(test)]
pub(crate) fn first_connected_drm_output_in(drm_dir: &Path) -> Option<String> {
    let entries = fs::read_dir(drm_dir).ok()?;
    let mut candidates: Vec<(String, PathBuf)> = entries
        .filter_map(Result::ok)
        .filter_map(|entry| {
            let name = entry.file_name().to_string_lossy().into_owned();
            let rest = name.strip_prefix("card")?;
            let (card_digits, connector) = rest.split_once('-')?;
            if card_digits.is_empty()
                || !card_digits.chars().all(|c| c.is_ascii_digit())
                || connector.is_empty()
            {
                return None;
            }
            Some((connector.to_string(), entry.path().join("status")))
        })
        .collect();
    candidates.sort_by(|a, b| a.0.cmp(&b.0));

    for (connector, status_path) in candidates {
        if let Ok(status) = crate::fs_safe::read_string_bounded_strict(&status_path, 64 * 1024, false)
            && status.trim().eq_ignore_ascii_case("connected")
        {
            return Some(connector);
        }
    }
    None
}

/// Stateful controller managing wallpaper state, native `niridesk-stage` & `niridesk-wallpaperd`
/// NDJSON IPC, smart pause/resume on fullscreen/gaming/lock, smart audio mute, and playlist rotation.
pub struct WallpaperBackendController {
    state_path: PathBuf,
    pub(crate) state: WallpaperStateFile,
    pub(crate) stage: StageSession,
    pub(crate) wallpaperd: WallpaperdSession,
    pub(super) screen_locked: bool,
    pub(super) effective_muted: bool,
    pub(super) smart_auto_muted: bool,
    pub(crate) scheduler: PlaylistScheduler,
}

impl WallpaperBackendController {
    pub fn new(state_path: impl Into<PathBuf>, state: WallpaperStateFile) -> Self {
        let effective_muted = state.audio.muted;
        Self {
            state_path: state_path.into(),
            state,
            stage: StageSession::new(),
            wallpaperd: WallpaperdSession::new(),
            screen_locked: false,
            effective_muted,
            smart_auto_muted: false,
            scheduler: PlaylistScheduler::new(),
        }
    }

    pub fn from_default_state() -> Self {
        let path = WallpaperStateFile::default_path();
        let state = WallpaperStateFile::load_from(&path).unwrap_or_default();
        Self::new(path, state)
    }

    pub fn state(&self) -> &WallpaperStateFile {
        &self.state
    }

    pub fn state_mut(&mut self) -> &mut WallpaperStateFile {
        &mut self.state
    }

    pub fn save_state(&self) -> Result<(), WallpaperError> {
        self.state.save_to(&self.state_path)
    }

    pub(super) fn record_selection(&mut self, path: String, mode: &str, preview: Option<&Path>) {
        self.state.selection = Some(WallpaperSelectionEntry {
            path,
            mode: mode.to_string(),
            fallback: preview.map(|p| p.to_string_lossy().into_owned()),
        });
        if let Err(err) = self.save_state() {
            tracing::warn!(?err, path = %self.state_path.display(), "failed persisting wallpaper selection");
        }
    }

    /// Effective mute flag sent during live display updates — preserves `smart_auto_muted`
    /// even when `engine.auto_mute` is false (e.g., `PerfMode::Gaming` with `gaming_mute_wallpaper`).
    pub(crate) fn effective_muted_for_live_display(&self) -> bool {
        self.state.audio.muted || self.smart_auto_muted
    }

    /// Reap any stale managed `niridesk-stage` or `niridesk-wallpaperd` process left behind
    /// by a previous crashed shell instance (verified via `/proc/<pid>/cmdline`).
    pub fn reap_stale_managed_renderer() {
        super::stage_client::reap_stale_stage_pid();
        reap_stale_managed_renderer_pid();
    }

    /// Zero-AUR native backend policy: never directs users to install external AUR packages.
    pub fn backend_install_hint(_backend_bin: &str) -> &'static str {
        ""
    }
}
