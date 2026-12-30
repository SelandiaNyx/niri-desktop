//! Validate an entire connector snapshot and stage changes in the current
//! draft. These controls never construct a player command or use a socket.
//! A single Apply in the shared editor commits the complete display layout.

use std::collections::HashSet;
use std::rc::Rc;

use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{NiriOutput, WallpaperSelectionEntry};

use super::super::super::{Change, WallpaperDomainShared};
use super::super::output_row::PersistOutputFn;
use super::copy_and_sanitize::{
    ASSIGNMENT_LOG_TOKEN_MAX_CHARS, format_save_output_error,
    is_safe_output_name, is_safe_wallpaper_path, sanitize_assignment_display_text,
};
use crate::domains::DomainCoordinator;

/// Never turn an ambiguous set of connectors into a smaller apparently
/// valid layout. Disconnected pins remain stored separately and editable.
pub(super) fn checked_outputs(outputs: impl IntoIterator<Item=NiriOutput>) -> Option<Vec<NiriOutput>> {
    let mut names = HashSet::new();
    outputs.into_iter()
        .filter(|out| out.current_mode.is_some() || out.logical.is_some())
        .map(|mut out| {
            if !is_safe_output_name(&out.name) || !names.insert(out.name.clone()) {
                return None;
            }
            out.make = sanitize_assignment_display_text(&out.make,ASSIGNMENT_LOG_TOKEN_MAX_CHARS);
            out.model = sanitize_assignment_display_text(&out.model,ASSIGNMENT_LOG_TOKEN_MAX_CHARS);
            Some(out)
        }).collect()
}

pub(super) fn valid_selection(entry: &WallpaperSelectionEntry) -> bool {
    !entry.path.trim().is_empty() && is_safe_wallpaper_path(&entry.path) &&
        matches!(entry.mode.as_str(),"preview" | "live" | "image" | "video") &&
        entry.fallback.as_deref().is_none_or(|path| !path.trim().is_empty() && is_safe_wallpaper_path(path))
}

pub(super) fn build_persist_outputs_fn(
    shared: &WallpaperDomainShared,
    coord: &DomainCoordinator,
    loc: UiLocale,
) -> PersistOutputFn {
    let sh = shared.clone();
    let coord = coord.clone();
    Rc::new(move |name, entry, _| {
        if !is_safe_output_name(&name) || !entry.as_ref().is_none_or(valid_selection) {
            coord.toast(&format_save_output_error(tr(loc, "屏幕名称或媒体路径无效。",
                "Invalid display name or media path."), loc));
            return;
        }
        sh.changed(Change::Layout);
    })
}
