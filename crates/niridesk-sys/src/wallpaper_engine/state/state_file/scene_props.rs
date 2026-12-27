//! Workshop `scene_properties` accessors and embedded Steam root hints for [`WallpaperStateFile`].
//!
//! - **What this file owns**: Sorted, NUL/`=`-filtered reads, updates, and resets under
//!   `extra["scene_properties"]`, plus extracting Workshop `431960` root paths from `assets`,
//!   `scene_properties`, and `wallpaper_properties`.
//! - **Explicitly does NOT own**: `project.json` schema parsing (`../../scene_props.rs`) or state
//!   file I/O (`persistence.rs`).

use std::collections::HashSet;
use std::os::unix::ffi::OsStrExt;
use std::path::{Component, Path, PathBuf};

use serde_json::{Map, Value};

use super::WallpaperStateFile;

const MAX_EMBEDDED_WORKSHOP_ROOTS: usize = 32;
const MAX_EMBEDDED_ROOT_BYTES: usize = 4096;

fn is_safe_embedded_root(path: &Path) -> bool {
    let raw = path.as_os_str().as_bytes();
    if raw.is_empty()
        || raw.len() > MAX_EMBEDDED_ROOT_BYTES
        || !path.is_absolute()
        || raw.iter().any(|&b| b < 0x20 || b == 0x7f)
    {
        return false;
    }
    !path
        .components()
        .any(|c| matches!(c, Component::ParentDir))
}

fn push_safe_embedded_root(roots: &mut Vec<PathBuf>, seen: &mut HashSet<PathBuf>, root: PathBuf) {
    if roots.len() < MAX_EMBEDDED_WORKSHOP_ROOTS
        && is_safe_embedded_root(&root)
        && seen.insert(root.clone())
    {
        roots.push(root);
    }
}

impl WallpaperStateFile {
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
        let has_forbidden = |s: &str| {
            s.chars()
                .any(|c| c.is_control() || crate::text_sanitize::is_bidi_or_invisible_format(c))
        };
        let key = canonical_key.trim().trim_end_matches('/');
        let pkey = prop_key.trim();
        if key.is_empty()
            || pkey.is_empty()
            || pkey.contains('=')
            || has_forbidden(canonical_key)
            || has_forbidden(prop_key)
            || has_forbidden(value)
        {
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

    /// Extract bounded, validated Workshop `431960` root hints embedded in `assets`,
    /// `scene_properties`, or `wallpaper_properties`.
    pub fn embedded_workshop_roots(&self) -> Vec<PathBuf> {
        let mut roots = Vec::new();
        let mut seen = HashSet::new();

        if let Some(ref assets) = self.assets
            && let Some(idx) = assets.find("/steamapps/")
        {
            let base = PathBuf::from(&assets[..idx]);
            push_safe_embedded_root(
                &mut roots,
                &mut seen,
                base.join("steamapps/workshop/content/431960"),
            );
            push_safe_embedded_root(
                &mut roots,
                &mut seen,
                base.join("steamapps/common/wallpaper_engine/projects/myprojects"),
            );
        }

        for map_key in ["scene_properties", "wallpaper_properties"] {
            if roots.len() >= MAX_EMBEDDED_WORKSHOP_ROOTS {
                break;
            }
            if let Some(obj) = self.extra.get(map_key).and_then(Value::as_object) {
                for item_path in obj.keys() {
                    if roots.len() >= MAX_EMBEDDED_WORKSHOP_ROOTS {
                        break;
                    }
                    if let Some(idx) = item_path.find("/workshop/content/431960") {
                        let root =
                            PathBuf::from(&item_path[..idx + "/workshop/content/431960".len()]);
                        push_safe_embedded_root(&mut roots, &mut seen, root);
                    }
                }
            }
        }
        roots
    }
}
