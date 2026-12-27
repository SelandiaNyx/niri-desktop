//! Persistence, favorites, playlist queue, and local root-path mutations for
//! [`WallpaperStateFile`].
//!
//! - **What this file owns**: `wallpaper.json` default path lookup, bounded symlink-rejecting
//!   loads via `fs_safe::read_string_bounded_strict`, `0o600` atomic saves via
//!   `atomic_write_private` with a 4 MiB ceiling, favorites, playlist queue ops, and `roots` ops.
//! - **Explicitly does NOT own**: Per-output overrides (`display_and_outputs.rs`) or Workshop
//!   `scene_properties` helpers (`scene_props.rs`).

use std::fs;
use std::path::{Path, PathBuf};

use crate::db::state_root_dir;

use super::WallpaperStateFile;
use super::super::WallpaperPlaylistEntry;
use super::super::super::{WallpaperError, atomic_write_private};

/// Hard ceiling for both reading and writing `wallpaper.json` to guard against runaway files.
const MAX_WALLPAPER_STATE_BYTES: usize = 4 * 1024 * 1024;

impl WallpaperStateFile {
    pub fn default_path() -> PathBuf {
        state_root_dir().join("wallpaper.json")
    }

    pub fn load_from(path: &Path) -> Result<Self, WallpaperError> {
        let raw = match crate::fs_safe::read_string_bounded_strict(
            path,
            MAX_WALLPAPER_STATE_BYTES,
            true,
        ) {
            Ok(s) => s,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(Self::default()),
            Err(err) => return Err(err.into()),
        };
        let stripped = raw.strip_prefix('\u{feff}').unwrap_or(&raw);
        Ok(serde_json::from_str(stripped)?)
    }

    pub fn load_default() -> Self {
        Self::load_from(&Self::default_path()).unwrap_or_default()
    }

    pub fn save_to(&self, path: &Path) -> Result<(), WallpaperError> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let mut bytes = serde_json::to_vec_pretty(self)?;
        bytes.push(b'\n');
        if bytes.len() > MAX_WALLPAPER_STATE_BYTES {
            return Err(WallpaperError::InvalidConfig(
                "wallpaper.json exceeds 4 MiB safety limit".into(),
            ));
        }
        atomic_write_private(path, &bytes)?;
        Ok(())
    }

    pub fn is_favorite(&self, path_or_id: &str) -> bool {
        self.favorites.iter().any(|fav| {
            fav == path_or_id
                || (!path_or_id.is_empty() && fav.ends_with(&format!("/{path_or_id}")))
        })
    }

    pub fn toggle_favorite(&mut self, canonical_path: &str) -> bool {
        if let Some(idx) = self.favorites.iter().position(|f| f == canonical_path) {
            self.favorites.remove(idx);
            false
        } else {
            self.favorites.push(canonical_path.to_string());
            true
        }
    }

    /// Return `true` when `canonical_key` is present in the curated `playlist.items` queue.
    pub fn is_in_playlist(&self, canonical_key: &str) -> bool {
        self.playlist
            .items
            .iter()
            .any(|entry| entry.path == canonical_key)
    }

    /// Add or remove `canonical_key` from the curated `playlist.items` queue (deduplicated).
    /// Returns `true` when added and `false` when removed or when `canonical_key` is blank.
    pub fn toggle_playlist_item(&mut self, canonical_key: &str, mode: &str) -> bool {
        if canonical_key.trim().is_empty() {
            return false;
        }
        if self
            .playlist
            .items
            .iter()
            .any(|entry| entry.path == canonical_key)
        {
            self.playlist
                .items
                .retain(|entry| entry.path != canonical_key);
            false
        } else {
            self.playlist.items.push(WallpaperPlaylistEntry {
                path: canonical_key.to_string(),
                mode: mode.to_string(),
            });
            true
        }
    }

    /// Reorder an item in `playlist.items` from `from_idx` to `to_idx`. Returns `true` when moved.
    pub fn move_playlist_item(&mut self, from_idx: usize, to_idx: usize) -> bool {
        let len = self.playlist.items.len();
        if from_idx >= len || to_idx >= len || from_idx == to_idx {
            return false;
        }
        let item = self.playlist.items.remove(from_idx);
        self.playlist.items.insert(to_idx, item);
        true
    }

    /// Remove an entry at `idx` from `playlist.items`. Returns `true` if removed.
    pub fn remove_playlist_item_at(&mut self, idx: usize) -> bool {
        if idx >= self.playlist.items.len() {
            return false;
        }
        self.playlist.items.remove(idx);
        true
    }

    /// Remove all entries from `playlist.items`.
    pub fn clear_playlist_items(&mut self) {
        self.playlist.items.clear();
    }

    /// Add a local wallpaper folder or media file path to `roots` (deduplicated).
    pub fn add_root_path(&mut self, raw_path: &Path) -> bool {
        let canonical = fs::canonicalize(raw_path).unwrap_or_else(|_| raw_path.to_path_buf());
        let text = canonical.to_string_lossy().into_owned();
        if text.trim().is_empty() || self.roots.iter().any(|r| r == &text) {
            return false;
        }
        self.roots.push(text);
        true
    }

    /// Remove a local wallpaper folder or file path from `roots`.
    pub fn remove_root_path(&mut self, target: &str) -> bool {
        let before = self.roots.len();
        self.roots.retain(|r| r != target);
        self.roots.len() != before
    }
}
