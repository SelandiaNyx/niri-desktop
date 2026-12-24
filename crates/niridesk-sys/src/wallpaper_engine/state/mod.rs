//! Lossless `~/.local/state/niridesk/wallpaper.json` state schema, per-output connector
//! overrides (`outputs.<connector>`), playlist queue operations, and `WallpaperFitMode` geometry
//! math.
//!
//! - **What this module owns**:
//!   - [`models`]: serde data types (`WallpaperSelectionEntry`, `WallpaperAudioConfig`,
//!     `WallpaperPlaylistEntry`, `WallpaperPlaylistConfig`, `WallpaperEnginePrefs`,
//!     `WallpaperRatingFilter`, `WallpaperOutputOverride`).
//!   - [`display_fit`]: `WallpaperFitMode`, `resolve_effective_fit_mode`,
//!     `compute_wallpaper_draw_rect`, and `WallpaperDisplayPrefs`.
//!   - [`state_file`]: `WallpaperStateFile` persistence, playlist mutations, per-output overrides,
//!     and scene property helpers.
//! - **Explicitly does NOT own**: Directory scanning (`scanner/`), `project.json` property parsing
//!   (`scene_props.rs`), occlusion/mute scheduling (`policies.rs`), or daemon IPC (`controller.rs`).

mod display_fit;
mod models;
mod state_file;

#[cfg(test)]
mod tests;

pub use display_fit::{
    WallpaperDisplayPrefs, WallpaperFitMode, compute_wallpaper_draw_rect,
    resolve_effective_fit_mode,
};
pub use models::{
    WallpaperAudioConfig, WallpaperEnginePrefs, WallpaperOutputOverride, WallpaperPlaylistConfig,
    WallpaperPlaylistEntry, WallpaperRatingFilter, WallpaperSelectionEntry,
};
pub use state_file::WallpaperStateFile;
