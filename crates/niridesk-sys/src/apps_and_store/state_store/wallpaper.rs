//! Wallpaper JSON state schema (`wallpaper.json`) and static backdrop fallback resolver for
//! `apps_and_store::state_store`.
//!
//! - **What this file owns**: `WallpaperSelection`, `WallpaperAudioPrefs`,
//!   `WallpaperPlaylistItem`, `WallpaperPlaylist`, `MigratedWallpaperState`, and
//!   `MigratedWallpaperState::resolved_static_backdrop`.
//! - **Explicitly does NOT own**: Filesystem loading (`loader.rs`), live wallpaper rendering
//!   (`niridesk-backdrop`), or mutating `wallpaper.json`.
//! - **Safety & degradation invariants**: Missing fields default cleanly; static backdrop
//!   resolution prefers an existing fallback file, then an existing primary file, and finally
//!   returns a non-empty fallback path string without panicking or mutating disk state.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WallpaperSelection {
    #[serde(default)]
    pub path: String,
    #[serde(default)]
    pub mode: String,
    #[serde(default)]
    pub fallback: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WallpaperAudioPrefs {
    #[serde(default)]
    pub muted: bool,
    #[serde(default = "default_vol_100")]
    pub volume: u8,
}

fn default_vol_100() -> u8 {
    100
}

impl Default for WallpaperAudioPrefs {
    fn default() -> Self {
        Self {
            muted: false,
            volume: 100,
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WallpaperPlaylistItem {
    pub path: String,
    #[serde(default)]
    pub mode: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WallpaperPlaylist {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default)]
    pub trigger: String,
    #[serde(default)]
    pub minutes: u32,
    #[serde(default)]
    pub order: String,
    #[serde(default)]
    pub items: Vec<WallpaperPlaylistItem>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MigratedWallpaperState {
    #[serde(default)]
    pub roots: Vec<String>,
    #[serde(default)]
    pub assets: Option<String>,
    #[serde(default)]
    pub selection: WallpaperSelection,
    #[serde(default)]
    pub audio: WallpaperAudioPrefs,
    #[serde(default)]
    pub playlist: WallpaperPlaylist,
}

impl MigratedWallpaperState {
    /// Resolve the best static image path for `niridesk-shell` `Background` layer & `niridesk-lock`
    /// (returning the cached Workshop PNG `fallback` when `selection.mode == "live"`).
    pub fn resolved_static_backdrop(&self) -> Option<PathBuf> {
        if let Some(ref fb) = self.selection.fallback
            && !fb.is_empty()
            && Path::new(fb).is_file()
        {
            return Some(PathBuf::from(fb));
        }
        if !self.selection.path.is_empty() && Path::new(&self.selection.path).is_file() {
            return Some(PathBuf::from(&self.selection.path));
        }
        self.selection
            .fallback
            .as_deref()
            .filter(|s| !s.is_empty())
            .map(PathBuf::from)
    }
}
