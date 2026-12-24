//! [`WallpaperStateFile`] persistence, playlist mutations, per-output connector overrides, and
//! Workshop scene-property accessors.
//!
//! - **What this file owns**: `WallpaperStateFile` and all methods reading/mutating `wallpaper.json`
//!   losslessly via `fs_safe::read_string_bounded_strict` and `atomic_write_private`.
//! - **Explicitly does NOT own**: Fit-mode math (`display_fit.rs`) or leaf serde types (`models.rs`).

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::db::state_root_dir;

use super::super::{WallpaperError, atomic_write_private};
use super::{
    WallpaperAudioConfig, WallpaperDisplayPrefs, WallpaperEnginePrefs, WallpaperFitMode,
    WallpaperOutputOverride, WallpaperPlaylistConfig, WallpaperPlaylistEntry,
    WallpaperRatingFilter, WallpaperSelectionEntry,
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

impl WallpaperStateFile {
    pub fn default_path() -> PathBuf {
        state_root_dir().join("wallpaper.json")
    }

    pub fn load_from(path: &Path) -> Result<Self, WallpaperError> {
        const MAX_WALLPAPER_STATE_BYTES: usize = 4 * 1024 * 1024;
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
        if bytes.len() > 4 * 1024 * 1024 {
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
    /// Returns `true` when added and `false` when removed.
    pub fn toggle_playlist_item(&mut self, canonical_key: &str, mode: &str) -> bool {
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

    /// Return per-wallpaper alignment override (`"auto"` / `"cover"` / `"contain"` / `"stretch"` / `"center"`)
    /// saved in `wallpaper_properties[canonical_key].alignment`, if set.
    pub fn per_wallpaper_alignment(&self, canonical_key: &str) -> Option<WallpaperFitMode> {
        let obj = self
            .extra
            .get("wallpaper_properties")
            .and_then(Value::as_object)?
            .get(canonical_key)
            .and_then(Value::as_object)?;
        let raw = obj.get("alignment").and_then(Value::as_str)?.trim();
        if raw.is_empty() {
            None
        } else {
            Some(WallpaperFitMode::parse(raw))
        }
    }

    /// Merge optional per-wallpaper overrides from `wallpaper_properties[canonical_key]`
    /// onto global `self.display`.
    pub fn effective_display_for(&self, canonical_key: Option<&str>) -> WallpaperDisplayPrefs {
        let mut out = self.display.clone();
        let Some(key) = canonical_key.map(str::trim).filter(|s| !s.is_empty()) else {
            return out;
        };
        let Some(entry) = self
            .extra
            .get("wallpaper_properties")
            .and_then(Value::as_object)
            .and_then(|map| map.get(key))
            .and_then(Value::as_object)
        else {
            return out;
        };
        if let Some(raw_align) = entry.get("alignment").and_then(Value::as_str) {
            let trimmed = raw_align.trim();
            if !trimmed.is_empty() {
                out.mode = WallpaperFitMode::parse(trimmed).as_str().to_string();
            }
        }
        if let Some(ax) = entry.get("align_x").and_then(Value::as_f64)
            && ax.is_finite()
        {
            out.align_x = ax.clamp(-1.0, 1.0);
        }
        if let Some(ay) = entry.get("align_y").and_then(Value::as_f64)
            && ay.is_finite()
        {
            out.align_y = ay.clamp(-1.0, 1.0);
        }
        if let Some(z) = entry.get("zoom").and_then(Value::as_f64)
            && z.is_finite()
            && z > 0.0
        {
            out.zoom = z.clamp(0.5, 2.5);
        }
        if let Some(blur) = entry.get("blur_backdrop").and_then(Value::as_bool) {
            out.blur_backdrop = blur;
        }
        out
    }

    /// Return the configured override for a specific Niri output connector (if any).
    pub fn output_override(&self, output_name: &str) -> Option<&WallpaperOutputOverride> {
        let trimmed = output_name.trim();
        if trimmed.is_empty() {
            return None;
        }
        self.outputs.get(trimmed)
    }

    /// Pin or unpin (`None`) an explicit wallpaper selection on `output_name`.
    pub fn set_output_wallpaper(
        &mut self,
        output_name: &str,
        entry: Option<WallpaperSelectionEntry>,
    ) {
        let key = output_name.trim();
        if key.is_empty() || key.eq_ignore_ascii_case("all") {
            return;
        }
        let cleaned = entry.filter(|e| !e.path.trim().is_empty());
        if let Some(sel) = cleaned {
            self.outputs.entry(key.to_string()).or_default().selection = Some(sel);
        } else if let Some(ov) = self.outputs.get_mut(key) {
            ov.selection = None;
            if ov.is_empty() {
                self.outputs.remove(key);
            }
        }
    }

    /// Set or clear (`None`) a per-output fit mode override for `output_name`.
    pub fn set_output_fit_mode(
        &mut self,
        output_name: &str,
        mode_override: Option<WallpaperFitMode>,
    ) {
        let key = output_name.trim();
        if key.is_empty() || key.eq_ignore_ascii_case("all") {
            return;
        }
        match mode_override {
            Some(mode) => {
                self.outputs.entry(key.to_string()).or_default().fit_mode =
                    Some(mode.as_str().to_string());
            }
            None => {
                if let Some(ov) = self.outputs.get_mut(key) {
                    ov.fit_mode = None;
                    if ov.is_empty() {
                        self.outputs.remove(key);
                    }
                }
            }
        }
    }

    /// Clear all per-output overrides for `output_name`, returning `true` if an entry existed.
    pub fn clear_output_override(&mut self, output_name: &str) -> bool {
        let key = output_name.trim();
        if key.is_empty() {
            return false;
        }
        self.outputs.remove(key).is_some()
    }

    /// Resolve the effective wallpaper selection for `output_name`, falling back to global `selection`.
    pub fn effective_selection_for_output(
        &self,
        output_name: Option<&str>,
    ) -> Option<&WallpaperSelectionEntry> {
        if let Some(out) = output_name
            && let Some(ov) = self.output_override(out)
            && let Some(ref sel) = ov.selection
            && !sel.path.trim().is_empty()
        {
            return Some(sel);
        }
        self.selection.as_ref()
    }

    /// Merge global `display`, per-wallpaper `wallpaper_properties[canonical_key]`, and optional
    /// per-output connector override `outputs[output_name]` in strictly increasing precedence.
    pub fn effective_display_for_output(
        &self,
        canonical_key: Option<&str>,
        output_name: Option<&str>,
    ) -> WallpaperDisplayPrefs {
        let mut out = self.effective_display_for(canonical_key);
        let Some(name) = output_name.map(str::trim).filter(|s| !s.is_empty()) else {
            return out;
        };
        let Some(ov) = self.output_override(name) else {
            return out;
        };
        if let Some(fit) = ov.parsed_fit_mode() {
            out.mode = fit.as_str().to_string();
        }
        if let Some(ax) = ov.align_x
            && ax.is_finite()
        {
            out.align_x = ax.clamp(-1.0, 1.0);
        }
        if let Some(ay) = ov.align_y
            && ay.is_finite()
        {
            out.align_y = ay.clamp(-1.0, 1.0);
        }
        if let Some(z) = ov.zoom
            && z.is_finite()
            && z > 0.0
        {
            out.zoom = z.clamp(0.5, 2.5);
        }
        out
    }

    /// Update or clear `wallpaper_properties[canonical_key]` alignment while preserving
    /// any existing shader/color keys (`brightness`, `contrast`, `speed`, `schemecolor`, etc.).
    pub fn set_per_wallpaper_alignment(
        &mut self,
        canonical_key: &str,
        mode_override: Option<WallpaperFitMode>,
    ) {
        let key = canonical_key.trim();
        if key.is_empty() {
            return;
        }
        let props = self
            .extra
            .entry("wallpaper_properties".to_string())
            .or_insert_with(|| Value::Object(Map::new()));
        if !props.is_object() {
            *props = Value::Object(Map::new());
        }
        let Some(map) = props.as_object_mut() else {
            return;
        };
        match mode_override {
            Some(mode) => {
                let entry = map
                    .entry(key.to_string())
                    .or_insert_with(|| Value::Object(Map::new()));
                if !entry.is_object() {
                    *entry = Value::Object(Map::new());
                }
                if let Some(obj) = entry.as_object_mut() {
                    obj.insert(
                        "alignment".to_string(),
                        Value::String(mode.as_str().to_string()),
                    );
                }
            }
            None => {
                if let Some(obj) = map.get_mut(key).and_then(Value::as_object_mut) {
                    obj.insert("alignment".to_string(), Value::String(String::new()));
                }
            }
        }
    }

    /// Return sorted `(property_key, string_value)` overrides stored under
    /// `extra["scene_properties"][canonical_key]` for `linux-wallpaperengine --set-property`.
    pub fn scene_properties_for(&self, canonical_key: &str) -> Vec<(String, String)> {
        let trimmed = canonical_key.trim().trim_end_matches('/');
        if trimmed.is_empty() {
            return Vec::new();
        }
        let Some(root) = self.extra.get("scene_properties").and_then(Value::as_object) else {
            return Vec::new();
        };
        let entry = root.get(trimmed).or_else(|| {
            root.iter()
                .find(|(k, _)| k.trim().trim_end_matches('/') == trimmed)
                .map(|(_, v)| v)
        });
        let Some(map) = entry.and_then(Value::as_object) else {
            return Vec::new();
        };
        let mut pairs: Vec<(String, String)> = map
            .iter()
            .filter_map(|(k, v)| {
                let key = k.trim();
                if key.is_empty() || key.contains('=') || key.contains('\0') {
                    return None;
                }
                let val_str = match v {
                    Value::String(s) => s.clone(),
                    Value::Bool(b) => if *b { "1" } else { "0" }.to_string(),
                    Value::Number(n) => n.to_string(),
                    _ => return None,
                };
                if val_str.contains('\0') {
                    return None;
                }
                Some((key.to_string(), val_str))
            })
            .collect();
        pairs.sort_by(|a, b| a.0.cmp(&b.0));
        pairs
    }

    /// Return a single overridden scene property string value, if present.
    pub fn scene_property_value(&self, canonical_key: &str, prop_key: &str) -> Option<String> {
        self.scene_properties_for(canonical_key)
            .into_iter()
            .find(|(k, _)| k == prop_key)
            .map(|(_, v)| v)
    }

    /// Persist a single per-scene property override into `extra["scene_properties"][canonical_key]`.
    pub fn set_scene_property(&mut self, canonical_key: &str, prop_key: &str, value: &str) {
        let key = canonical_key.trim().trim_end_matches('/');
        let pkey = prop_key.trim();
        if key.is_empty() || pkey.is_empty() || pkey.contains('=') || pkey.contains('\0') {
            return;
        }
        let root = self
            .extra
            .entry("scene_properties".to_string())
            .or_insert_with(|| Value::Object(Map::new()));
        if !root.is_object() {
            *root = Value::Object(Map::new());
        }
        let Some(root_map) = root.as_object_mut() else {
            return;
        };
        let entry = root_map
            .entry(key.to_string())
            .or_insert_with(|| Value::Object(Map::new()));
        if !entry.is_object() {
            *entry = Value::Object(Map::new());
        }
        if let Some(obj) = entry.as_object_mut() {
            obj.insert(pkey.to_string(), Value::String(value.to_string()));
        }
    }

    /// Clear all saved `scene_properties` overrides for `canonical_key`.
    pub fn reset_scene_properties(&mut self, canonical_key: &str) -> bool {
        let key = canonical_key.trim().trim_end_matches('/');
        if key.is_empty() {
            return false;
        }
        let Some(root_map) = self
            .extra
            .get_mut("scene_properties")
            .and_then(Value::as_object_mut)
        else {
            return false;
        };
        let before = root_map.len();
        root_map.retain(|k, _| k.trim().trim_end_matches('/') != key);
        root_map.len() != before
    }

    /// Extract Workshop `431960` root hints embedded in `assets`, `scene_properties`, or `wallpaper_properties`.
    pub fn embedded_workshop_roots(&self) -> Vec<PathBuf> {
        let mut roots = Vec::new();
        if let Some(ref assets) = self.assets
            && let Some(idx) = assets.find("/steamapps/")
        {
            let base = PathBuf::from(&assets[..idx]);
            roots.push(base.join("steamapps/workshop/content/431960"));
            roots.push(base.join("steamapps/common/wallpaper_engine/projects/myprojects"));
        }

        for map_key in ["scene_properties", "wallpaper_properties"] {
            if let Some(obj) = self.extra.get(map_key).and_then(Value::as_object) {
                for item_path in obj.keys() {
                    if let Some(idx) = item_path.find("/workshop/content/431960") {
                        let root =
                            PathBuf::from(&item_path[..idx + "/workshop/content/431960".len()]);
                        if !roots.contains(&root) {
                            roots.push(root);
                        }
                    }
                }
            }
        }
        roots
    }
}
