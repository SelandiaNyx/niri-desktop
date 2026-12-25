//! Lossless `~/.local/state/niridesk/wallpaper.json` state schema and facade over persistence,
//! playlist/root mutations, per-output connector overrides, and Workshop scene properties.
//!
//! - **What this module owns**:
//!   - [`WallpaperStateFile`]: top-level serde schema preserving unknown Workshop keys in `extra`.
//!   - [`persistence`]: bounded `fs_safe` loads, `0o600` atomic saves, favorites, playlist queue,
//!     and local root-path mutations.
//!   - [`display_and_outputs`]: per-wallpaper alignment and per-output connector overrides.
//!   - [`scene_props`]: `scene_properties` CRUD and embedded Workshop `431960` root extraction.
//! - **Explicitly does NOT own**: Fit-mode math (`display_fit.rs`) or leaf serde types (`models.rs`).

mod display_and_outputs;
mod persistence;
mod scene_props;

#[cfg(test)]
mod tests;

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use super::{
    WallpaperAudioConfig, WallpaperDisplayPrefs, WallpaperEnginePrefs, WallpaperOutputOverride,
    WallpaperPlaylistConfig, WallpaperRatingFilter, WallpaperSelectionEntry,
};

/// Complete representation of `~/.local/state/niridesk/wallpaper.json`
/// preserving all Workshop `scene_properties`, `wallpaper_properties`, `playlists`, `outputs`,
/// and `presets`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct WallpaperStateFile {
    #[serde(default)]
    pub roots: Vec<String>,
    #[serde(default)]
    pub assets: Option<String>,
    #[serde(default)]
    pub selection: Option<WallpaperSelectionEntry>,
    #[serde(default)]
    pub audio: WallpaperAudioConfig,
    #[serde(default)]
    pub playlist: WallpaperPlaylistConfig,
    #[serde(default)]
    pub rating_filter: WallpaperRatingFilter,
    #[serde(default)]
    pub display: WallpaperDisplayPrefs,
    #[serde(default)]
    pub engine: WallpaperEnginePrefs,
    #[serde(default)]
    pub favorites: Vec<String>,
    #[serde(default)]
    pub paused: bool,
    #[serde(default)]
    pub manual_paused: bool,
    #[serde(default)]
    pub auto_pause_reasons: Vec<String>,
    /// Optional per-output wallpaper and display fit overrides keyed by dynamic Niri output name.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub outputs: BTreeMap<String, WallpaperOutputOverride>,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}
