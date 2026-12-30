//! Native `niridesk-wallpaperd` NDJSON IPC client & daemon session manager.
//!
//! - **What this module owns**:
//!   - Public protocol type re-exports from `niridesk-wallpaperd` (`WallpaperdClient`,
//!     `WallpaperdSubscriber`, `WallpaperdEvent`, `WallpaperdFitMode`, `WallpaperdLayer`,
//!     `WallpaperdLoadRequest`, `WallpaperdSetFitModeRequest`, `WALLPAPERD_DEFAULT_CROSSFADE_MS`).
//!   - [`ActiveWallpaperdState`] and [`WallpaperdSession`] split across cohesive submodules:
//!     - `sanitize`: strict runtime socket path checks, NUL/control path rejection, non-finite
//!       float/volume/crossfade/speed/hwdec clamping, and bounded timeout/buffer constants.
//!     - `session`: state container, accessors, binary resolution, exit/EOF polling, and bounded
//!       live property/pause/audio IPC dispatch.
//!     - `lifecycle`: FD-clean auto-spawn (`setsid` + `CLOSE_RANGE_CLOEXEC`), event subscriber
//!       task, subscribe-before-load dispatch, and ownership-aware teardown.
//! - **Explicitly does NOT own**: `niridesk-stage` (`stage_client/`), `wallpaper.json` persistence
//!   (`state/`), or top-level smart-pause/mute/playlist coordination (`controller/`).
//! - **Fault-isolation & safety boundaries**:
//!   - Never sends `SIGSTOP` to `niridesk-wallpaperd` (`SetPaused` performs clean 0% GPU/CPU freeze).
//!   - Subscribe during preparation, before playback or EOF notifications.
//!   - A manual daemon is never adopted. A managed one requires a pinned
//!     process, matching ownership and exact generation for each mutation.

mod batch;
mod controls;
mod lifecycle;
mod managed;
mod refresh;
mod sanitize;
mod session;
mod subscriber;

#[cfg(test)]
mod tests;

use std::path::PathBuf;
use std::time::Instant;

pub use niridesk_ipc::wallpaper::{
    DEFAULT_CROSSFADE_MS as WALLPAPERD_DEFAULT_CROSSFADE_MS,
    LoadRequest as WallpaperdLoadRequest, SetFitModeRequest as WallpaperdSetFitModeRequest,
    WallpaperEvent as WallpaperdEvent, WallpaperFitMode as WallpaperdFitMode,
    WallpaperLayer as WallpaperdLayer, WallpaperdClient, WallpaperdSubscriber,
    default_socket_path as default_wallpaperd_socket_path, normalize_output_target,
};

use super::state::{WallpaperEnginePrefs, WallpaperFitMode};

pub(crate) use self::session::WallpaperdSession;
pub(crate) use refresh::concrete;
pub use refresh::{OutputChange, OutputRefresh};

pub(crate) fn to_wallpaperd_fit_mode(mode: WallpaperFitMode) -> WallpaperdFitMode {
    match mode {
        WallpaperFitMode::Auto => WallpaperdFitMode::Auto,
        WallpaperFitMode::Cover => WallpaperdFitMode::Cover,
        WallpaperFitMode::Contain => WallpaperdFitMode::Contain,
        WallpaperFitMode::Stretch => WallpaperdFitMode::Stretch,
        WallpaperFitMode::Center => WallpaperdFitMode::Center,
    }
}

pub(crate) fn to_wallpaperd_layer(prefs: &WallpaperEnginePrefs) -> WallpaperdLayer {
    WallpaperdLayer::parse_lossy(&prefs.layer)
}

pub(crate) struct ActiveWallpaperdState {
    binding: Option<refresh::Binding>,
    pub(crate) pid: u32,
    pub(crate) item_key: String,
    pub(crate) video_path: PathBuf,
    pub(crate) output_name: Option<String>,
    pub(crate) effective_mode: WallpaperFitMode,
    pub(crate) layer: WallpaperdLayer,
    pub(crate) backdrop_fallback: Option<PathBuf>,
    pub(crate) last_eof_advance_attempt: Option<Instant>,
    pub(crate) paused: bool,
}
