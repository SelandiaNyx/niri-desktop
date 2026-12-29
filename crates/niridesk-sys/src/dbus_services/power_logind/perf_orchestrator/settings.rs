//! Typed, lossless edits of performance.json. Mode and auto form one
//! transaction. Wallpaper flags have separate authority and cannot undo a
//! newer profile change. No callbacks, hardware or shell IPC live here.

use crate::{
    apps_and_store::MigratedPerformanceState,
    db::state_root_dir,
    json_document::Object,
    preference_document::{Document, File},
};
use niridesk_ipc::{PerfMode, PerformanceSettings};
use std::{
    io::{self, ErrorKind},
    path::Path,
};

const PROFILE: &[&str] = &["mode", "work_mode", "auto_dynamic"];
const WALLPAPER: &[&str] = &["gaming_pause_wallpaper", "gaming_mute_wallpaper"];

fn decode(raw: &str) -> io::Result<MigratedPerformanceState> {
    // Contrast an absent setting (safe default) with a future or malformed
    // mode explicitly present in the file. Never normalize the latter to
    // Balanced and overwrite it with a known label on the next click.
    let fields = Object::parse(raw, 4096)?;
    // Preserve an older document that only recorded work_mode. A
    // present but invalid mode must still prevent an edit.
    let mut settings = MigratedPerformanceState {
        mode: String::new(),
        ..MigratedPerformanceState::default()
    };
    for (name, value) in fields.iter() {
        match name {
            "mode" | "work_mode" => {
                let slug: String =
                    serde_json::from_str(value).map_err(|_| ErrorKind::InvalidData)?;
                if PerfMode::from_slug(&slug).is_none() {
                    return Err(ErrorKind::InvalidData.into());
                }
                if name == "mode" {
                    settings.mode = slug;
                } else {
                    settings.work_mode = slug;
                }
            }
            "auto_dynamic" => settings.auto_dynamic = serde_json::from_str(value)?,
            "gaming_pause_wallpaper" => {
                settings.gaming_pause_wallpaper = serde_json::from_str(value)?
            }
            "gaming_mute_wallpaper" => {
                settings.gaming_mute_wallpaper = serde_json::from_str(value)?
            }
            // Retired or malformed optional fields are not an excuse to
            // rewrite private data or to enable a new automatic effect.
            "gaming_auto_dnd" => {
                settings.gaming_auto_dnd = serde_json::from_str(value).unwrap_or(false)
            }
            "custom_game_app_ids" => {
                settings.custom_game_app_ids = serde_json::from_str::<Vec<String>>(value)
                    .ok()
                    .filter(|ids| ids.len() <= 1024)
                    .unwrap_or_default();
            }
            _ => {}
        }
    }
    Ok(settings)
}

fn saved(settings: &MigratedPerformanceState) -> PerformanceSettings {
    PerformanceSettings {
        mode: settings.resolved_perf_mode(),
        auto_enabled: settings.auto_dynamic,
    }
}

#[derive(Clone)]
pub(crate) struct PerformanceDocument {
    doc: Document,
    pub(super) data: MigratedPerformanceState,
}

impl PerformanceDocument {
    fn from_doc(doc: Document) -> io::Result<Self> {
        let data = decode(doc.raw())?;
        Ok(Self { doc, data })
    }

    pub(crate) fn open_in(root: &Path) -> io::Result<Self> {
        Self::from_doc(Document::open_in(root, File::Performance)?)
    }

    pub(crate) fn saved(&self) -> PerformanceSettings {
        saved(&self.data)
    }

    pub(super) fn same(&self, other: &Self) -> bool {
        self.doc.same_revision(&other.doc)
    }

    pub(crate) fn revision(&self) -> [u8; 32] {
        self.doc.revision()
    }

    pub(crate) fn check_current(&self) -> io::Result<()> {
        self.doc.check_current()
    }

    pub(crate) fn set(&self, mode: Option<PerfMode>, auto: Option<bool>) -> io::Result<Self> {
        let mut changes = Vec::new();
        if let Some(mode) = mode
            && self.saved().mode != mode
        {
            let value = serde_json::to_string(mode.as_slug())?;
            changes.push(("mode", value.clone()));
            // The legacy work_mode field only represents a non-game mode.
            // Focus holds never modify either field.
            if mode != PerfMode::Gaming {
                changes.push(("work_mode", value));
            }
        }
        if let Some(enabled) = auto
            && enabled != self.saved().auto_enabled
        {
            changes.push(("auto_dynamic", enabled.to_string()));
        }
        if changes.is_empty() {
            self.check_current()?;
            return Ok(self.clone());
        }
        Self::from_doc(self.doc.patch(&changes)?)
    }

    pub(crate) fn undo_saved(&self) -> Option<PerformanceSettings> {
        if !self.doc.undo_changes_only(PROFILE) {
            return None;
        }
        Some(saved(&decode(self.doc.undo_preview()?).ok()?))
    }

    pub(crate) fn undo(&self) -> io::Result<Self> {
        self.undo_saved().ok_or(ErrorKind::NotFound)?;
        Self::from_doc(self.doc.undo()?)
    }
}

/// A Studio wallpaper editor holds the exact reviewed document in memory.
/// Only detached worker callers perform I/O. The same file's latest receipt
/// might belong to a different panel, in which case undo is unavailable.
#[derive(Clone)]
pub struct PerformanceWallpaper(PerformanceDocument);

impl PerformanceWallpaper {
    #[cfg(test)]
    pub(super) fn fixture(doc: PerformanceDocument) -> Self {
        Self(doc)
    }

    pub fn inspect() -> io::Result<Self> {
        PerformanceDocument::open_in(&state_root_dir()).map(Self)
    }

    pub fn flags(&self) -> (bool, bool) {
        let data = &self.0.data;
        (data.gaming_pause_wallpaper, data.gaming_mute_wallpaper)
    }

    pub fn set(&self, pause: bool, mute: bool) -> io::Result<Self> {
        let (old_pause, old_mute) = self.flags();
        let mut changes = Vec::new();
        if pause != old_pause {
            changes.push((WALLPAPER[0], pause.to_string()));
        }
        if mute != old_mute {
            changes.push((WALLPAPER[1], mute.to_string()));
        }
        if changes.is_empty() {
            self.0.check_current()?;
            return Ok(self.clone());
        }
        PerformanceDocument::from_doc(self.0.doc.patch(&changes)?).map(Self)
    }

    pub fn undo_flags(&self) -> Option<(bool, bool)> {
        if !self.0.doc.undo_changes_only(WALLPAPER) {
            return None;
        }
        let saved = decode(self.0.doc.undo_preview()?).ok()?;
        Some((saved.gaming_pause_wallpaper, saved.gaming_mute_wallpaper))
    }

    pub fn undo(&self) -> io::Result<Self> {
        self.undo_flags().ok_or(ErrorKind::NotFound)?;
        PerformanceDocument::from_doc(self.0.doc.undo()?).map(Self)
    }
}
