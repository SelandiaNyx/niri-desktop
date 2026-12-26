//! Per-wallpaper alignment and per-output connector override resolution for [`WallpaperStateFile`].
//!
//! - **What this file owns**: Reading, merging, updating, and pruning
//!   `wallpaper_properties[key]` alignment preferences and `outputs[connector]` overrides in
//!   strictly increasing precedence (`global display` < `per-wallpaper` < `per-output`).
//! - **Explicitly does NOT own**: File I/O/playlist ops (`persistence.rs`), Workshop
//!   `scene_properties` (`scene_props.rs`), or fit-mode geometry math (`../display_fit.rs`).

use serde_json::{Map, Value};

use super::WallpaperStateFile;
use super::super::{
    WallpaperDisplayPrefs, WallpaperFitMode, WallpaperOutputOverride, WallpaperSelectionEntry,
};

impl WallpaperStateFile {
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
        out.align_x = out.clamped_align_x();
        out.align_y = out.clamped_align_y();
        out.zoom = out.clamped_zoom();
        out.duration = out.clamped_duration();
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
}
