//! Worker-only authority for appearance.json. Studio keeps the actual review
//! snapshot. Legacy Shell edits compare just the displayed keys before using
//! the same guarded storage and readback. Never expose raw extension values,
//! the undo receipt, or file paths on the daemon wire.

use super::{Document, File, fields};
use crate::AppearanceConfigFile;
use serde_json::Value;
use std::{
    io::{self, ErrorKind},
    path::Path,
};

// Audio amplification shares the historic file but has independent consequences.
// The visual editor owns appearance, placement, fonts and icon preferences,
// not changes to sound amplification or unrecognized extension keys.
pub(super) const EDITABLE: &[&str] = &[
    "preset",
    "color_mode",
    "eye_care",
    "corner_profile",
    "reduced_motion",
    "font_scale",
    "font",
    "font_size",
    "mono_font",
    "mono_size",
    "icon_theme",
    "opacity",
    "custom_opacity",
    "wallpaper_colors",
    "wallpaper_seed",
    "dynamic_palette_active",
    "dynamic_variant",
    "dynamic_seeds",
    "optical_frost_ring",
    "hue_nudge_deg",
    "chroma_scale",
    "rail_edge",
    "rail_style",
    "rail_show_telemetry",
    "stage_ui_residence",
    "ui_gtk_renderer",
];

#[derive(Clone)]
pub struct AppearanceDocument {
    document: Document,
    values: AppearanceConfigFile,
    undo: Option<AppearanceConfigFile>,
}

fn decode(text: &str) -> io::Result<AppearanceConfigFile> {
    // The legacy flattened map would deserialize arbitrary future numbers into
    // f64. Pass only the bounded schema through that parser, for display only.
    let known = fields::known(File::Appearance, text)?;
    AppearanceConfigFile::from_json_checked(known.as_bytes())
        .map_err(|_| ErrorKind::InvalidData.into())
}

fn verify_strings(value: &Value) -> bool {
    fn bounded(s: &str) -> bool {
        s.chars().count() <= 128
            && !s.chars().any(|c| c.is_control() || crate::text_sanitize::is_bidi_or_invisible_format(c))
    }
    match value {
        Value::String(s) => bounded(s),
        Value::Array(list) => {
            list.len() <= 256 && list.iter().all(|v| v.as_str().is_some_and(bounded))
        }
        _ => true,
    }
}

impl AppearanceDocument {
    pub fn open_in(root: &Path) -> io::Result<Self> {
        Self::from_document(Document::open_in(root, File::Appearance)?)
    }

    fn from_document(document: Document) -> io::Result<Self> {
        Ok(Self {
            values: decode(document.raw())?,
            undo: if document.undo_changes_only(EDITABLE) {
                document.undo_preview().and_then(|text| decode(text).ok())
            } else {
                None
            },
            document,
        })
    }

    pub fn values(&self) -> &AppearanceConfigFile {
        &self.values
    }

    pub(crate) fn belongs_to(&self, root: &Path) -> bool {
        self.document.root == root
    }

    /// Creating the first private publication journal can itself create
    /// the state root. Tolerate only that transition while the appearance
    /// file remains absent. An actual document always requires an exact CAS.
    pub(crate) fn check_publication_source(&self) -> io::Result<()> {
        if self.document.root_id.is_none()
            && self.document.snapshot.is_none()
            && Self::open_in(&self.document.root)?
                .document
                .snapshot
                .is_none()
        {
            return Ok(());
        }
        self.check_current()
    }

    pub fn check_current(&self) -> io::Result<()> {
        self.document.check_current()
    }

    /// Bind a reload to one exact reviewed file under one state root. Owners
    /// remain the filesystem and the existing peer credential checks. This
    /// fingerprint is a freshness check, never a capability or an identity.
    pub fn revision(&self) -> [u8; 32] {
        self.document.revision()
    }

    /// Studio computes a delta between two control projections. Unchanged
    /// fields may be normalized, absent, or use older spellings. Never write
    /// them just because the display projection differs from the source.
    pub fn save_projection(
        &self,
        before: &AppearanceConfigFile,
        after: &AppearanceConfigFile,
    ) -> io::Result<Self> {
        let before = serde_json::to_value(before)?;
        let after = serde_json::to_value(after)?;
        let current = serde_json::to_value(self.values())?;
        let changes = EDITABLE
            .iter()
            .filter_map(|&key| {
                (before.get(key) != after.get(key)).then_some((key, &current[key], &after[key]))
            })
            .collect::<Vec<_>>();
        self.compare_fields(&changes)
    }

    /// The Shell queues reversible before/after pairs while already on the
    /// GTK thread. It opens this document later on its serialized worker, so
    /// the expected fields must still match even before the file-level CAS.
    pub fn compare_fields(&self, changes: &[(&str, &Value, &Value)]) -> io::Result<Self> {
        self.apply_fields(changes, None)
    }

    /// Only a polarity change may originate from the day/night scheduler.
    /// Recheck the plan again while holding the shared state root lock.
    pub fn compare_scheduled_color(
        &self,
        revision: [u8; 32],
        before: &Value,
        after: &Value,
    ) -> io::Result<Self> {
        if !matches!(after.as_str(), Some("dark" | "light")) {
            return Err(ErrorKind::InvalidInput.into());
        }
        self.apply_fields(&[("color_mode", before, after)], Some(revision))
    }

    fn apply_fields(
        &self,
        changes: &[(&str, &Value, &Value)],
        plan: Option<[u8; 32]>,
    ) -> io::Result<Self> {
        let effective = serde_json::to_value(self.values())?;
        let mut serialized = Vec::new();
        for (index, &(key, old, next)) in changes.iter().enumerate() {
            if !File::Appearance.permits(key)
                || changes[..index].iter().any(|item| item.0 == key)
                || !verify_strings(next)
            {
                return Err(ErrorKind::InvalidInput.into());
            }
            let actual = effective.get(key).ok_or(ErrorKind::InvalidData)?;
            if actual == next {
                continue;
            }
            if actual != old {
                return Err(ErrorKind::AlreadyExists.into());
            }
            // Validate newly selected families and icon IDs before they
            // can feed a renderer. Preserve unrelated legacy spellings.
            let valid_name = match key {
                "font" | "mono_font" => next
                    .as_str()
                    .is_some_and(|v| crate::validate_font_family_name(v).is_ok_and(|s| s == v)),
                "icon_theme" if !next.is_null() => next
                    .as_str()
                    .is_some_and(|v| crate::validate_theme_id(v).is_ok_and(|s| s == v)),
                _ => true,
            };
            if !valid_name {
                return Err(ErrorKind::InvalidInput.into());
            }
            serialized.push((key, serde_json::to_string(next)?));
        }
        // Check sanitization and schema round trips on the exact proposal
        // before the history journal, lock, or filesystem is touched.
        if !serialized.is_empty() {
            let proposed = fields::render(File::Appearance, self.document.raw(), &serialized)?;
            let staged = serde_json::to_value(decode(&proposed)?)?;
            if changes
                .iter()
                .any(|&(key, _, next)| staged.get(key) != Some(next))
            {
                return Err(ErrorKind::InvalidInput.into());
            }
        }
        Self::from_document(self.document.patch_if_current(&serialized, plan)?)
    }

    /// A scene must not undo a palette, font or audio change, even when
    /// this file's latest more general undo happens to mention telemetry.
    pub(crate) fn telemetry_undo(&self) -> Option<bool> {
        self.document
            .undo_changes_only(&["rail_show_telemetry"])
            .then(|| self.undo_preview().map(|s| s.rail_show_telemetry))
            .flatten()
    }

    /// Field editors must never consume a broader theme or layout undo.
    /// Compare raw keys, since projection can conceal changes to defaults.
    pub fn undo_fields(&self, keys: &[&str]) -> Option<&AppearanceConfigFile> {
        if keys.is_empty()
            || !keys.iter().all(|key| EDITABLE.contains(key))
            || !self.document.undo_changes_only(keys)
        {
            return None;
        }
        self.undo_preview()
    }

    pub fn undo_preview(&self) -> Option<&AppearanceConfigFile> {
        self.undo.as_ref()
    }

    pub fn undo(&self) -> io::Result<Self> {
        self.undo_preview().ok_or(ErrorKind::NotFound)?;
        Self::from_document(self.document.undo()?)
    }
}

#[cfg(test)]
mod tests;
