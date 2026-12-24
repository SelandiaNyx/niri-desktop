//! Wallpaper scanner metadata types, scan limit constants, and native backend detection.
//!
//! - **What this file owns**: Shared data contracts for `wallpaper_engine::scanner`.
//! - **Explicitly does NOT touch**: Filesystem scanning or SHA-256 hashing.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::wallpaper_engine::{command_in_path, resolve_suite_binary};

pub(super) const MAX_LIBRARY_ITEMS: usize = 1500;
pub(super) const MAX_SCAN_VISITED_DIRS: usize = 6000;
pub(super) const FULL_SHA256_MAX_BYTES: u64 = 64 * 1024 * 1024;
pub(super) const LARGE_SAMPLE_BYTES: usize = 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WallpaperKind {
    Image,
    Video,
    Scene,
    Web,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WallpaperSource {
    Local,
    SteamWorkshop,
    WallpaperEngineDefault,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WallpaperResolution {
    Uhd4K,
    Qhd2K,
    Fhd1080p,
    Ultrawide,
    Portrait,
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AspectCategory {
    Standard16x9,
    Ultrawide21x9,
    Portrait,
    Other,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WallpaperItem {
    pub id: String,
    pub workshop_id: Option<String>,
    pub title: String,
    pub kind: WallpaperKind,
    pub source: WallpaperSource,
    /// Project folder for Workshop items, or parent folder for standalone files.
    pub canonical_key: String,
    pub project_dir: Option<PathBuf>,
    pub media_path: PathBuf,
    pub preview_path: Option<PathBuf>,
    pub tags: Vec<String>,
    pub resolution: WallpaperResolution,
    pub dimensions: Option<(u32, u32)>,
    pub aspect: AspectCategory,
    pub content_rating: String,
    pub favorite: bool,
    pub file_size_bytes: u64,
    pub modified_unix_secs: u64,
}

impl WallpaperItem {
    /// Best static preview image path for thumbnails or fallback backdrop rendering.
    pub fn effective_preview_image(&self) -> Option<&Path> {
        if let Some(ref p) = self.preview_path
            && p.is_file()
        {
            return Some(p.as_path());
        }
        if self.kind == WallpaperKind::Image && self.media_path.is_file() {
            return Some(self.media_path.as_path());
        }
        self.preview_path.as_deref()
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WallpaperBackendsInstalled {
    #[serde(default)]
    pub niridesk_wallpaperd: bool,
    #[serde(default)]
    pub niridesk_capture: bool,
    #[serde(default)]
    pub mpvpaper: bool,
    #[serde(default)]
    pub linux_wallpaperengine: bool,
    pub ffmpeg: bool,
}

/// Forward- and backward-compatible alias for [`WallpaperBackendsInstalled`].
pub type WallpaperToolchain = WallpaperBackendsInstalled;

impl WallpaperBackendsInstalled {
    pub fn detect() -> Self {
        Self {
            niridesk_wallpaperd: resolve_suite_binary("niridesk-wallpaperd").is_some(),
            niridesk_capture: resolve_suite_binary("niridesk-capture").is_some(),
            mpvpaper: false,
            linux_wallpaperengine: false,
            ffmpeg: command_in_path("ffmpeg"),
        }
    }

    /// Return `true` when the native live video wallpaper daemon (`niridesk-wallpaperd`)
    /// is available on this system (zero AUR fallbacks).
    pub const fn has_video_backend(&self) -> bool {
        self.niridesk_wallpaperd
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WallpaperLibrarySnapshot {
    pub items: Vec<WallpaperItem>,
    pub assets_dir: Option<PathBuf>,
    pub backends: WallpaperBackendsInstalled,
    pub scanned_roots: Vec<PathBuf>,
    pub truncated: bool,
}
