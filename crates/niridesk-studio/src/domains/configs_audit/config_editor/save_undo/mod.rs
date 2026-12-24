//! Atomic backup save (with Polkit `/etc` elevation) and one-click undo handlers
//! for `"configs-editor"`.
//!
//! - **What this facade owns**: `WeakEditorWidgets` (all 11 GTK handles downgraded to break
//!   `btn_save`/`btn_undo` self-cycles), `ConfigMutationTargets`, and `wire_save_and_undo`.

mod save_action;
mod undo_action;

#[cfg(test)]
mod tests;

use gtk4::prelude::*;
use niridesk_ipc::UiLocale;
use niridesk_sys::{ConfigCatalogEntry, ConfigCategory};

use super::super::ConfigsAuditHooks;
use super::editor_ui::EditorUi;
use super::file_loader::LoaderHandles;
use crate::domains::DomainCoordinator;
use crate::runtime::StudioRuntime;

#[derive(Clone)]
pub(super) struct WeakEditorWidgets {
    pub(super) file_dd: glib::WeakRef<gtk4::DropDown>,
    pub(super) backup_count_badge: glib::WeakRef<gtk4::Label>,
    pub(super) editor_buffer: glib::WeakRef<gtk4::TextBuffer>,
    pub(super) editor_view: glib::WeakRef<gtk4::TextView>,
    pub(super) diff_buffer: glib::WeakRef<gtk4::TextBuffer>,
    pub(super) diff_scroll: glib::WeakRef<gtk4::ScrolledWindow>,
    pub(super) editor_status_lbl: glib::WeakRef<gtk4::Label>,
    pub(super) btn_diff: glib::WeakRef<gtk4::Button>,
    pub(super) btn_validate: glib::WeakRef<gtk4::Button>,
    pub(super) btn_save: glib::WeakRef<gtk4::Button>,
    pub(super) btn_undo: glib::WeakRef<gtk4::Button>,
}

impl WeakEditorWidgets {
    fn from_ui(ui: &EditorUi) -> Self {
        Self {
            file_dd: ui.file_dd.downgrade(),
            backup_count_badge: ui.backup_count_badge.downgrade(),
            editor_buffer: ui.editor_buffer.downgrade(),
            editor_view: ui.editor_view.downgrade(),
            diff_buffer: ui.diff_buffer.downgrade(),
            diff_scroll: ui.diff_scroll.downgrade(),
            editor_status_lbl: ui.editor_status_lbl.downgrade(),
            btn_diff: ui.btn_diff.downgrade(),
            btn_validate: ui.btn_validate.downgrade(),
            btn_save: ui.btn_save.downgrade(),
            btn_undo: ui.btn_undo.downgrade(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct ConfigMutationTargets {
    pub(super) is_niri: bool,
    pub(super) is_fcitx: bool,
    pub(super) is_shell_state: bool,
    pub(super) needs_tunable_sync: bool,
}

impl ConfigMutationTargets {
    pub(super) fn from_entry(entry: &ConfigCatalogEntry) -> Self {
        let id = entry.id.as_str();
        Self {
            is_niri: entry.category == ConfigCategory::NiriModules,
            is_fcitx: id.contains("fcitx"),
            is_shell_state: id.starts_with("state.")
                || id.contains("appearance")
                || id.contains("language")
                || id.contains("night_light")
                || id.contains("power")
                || id.contains("performance"),
            needs_tunable_sync: matches!(
                id,
                "etc.pacman" | "etc.thp_madvise" | "etc.sysctl_studio"
            ),
        }
    }
}

pub(super) fn wire_save_and_undo(
    ui: &EditorUi,
    loader: &LoaderHandles,
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    hooks: &ConfigsAuditHooks,
    loc: UiLocale,
) {
    let weak = WeakEditorWidgets::from_ui(ui);
    save_action::wire_save_button(ui, &weak, loader, runtime, coord, hooks, loc);
    undo_action::wire_undo_button(ui, &weak, loader, runtime, coord, hooks, loc);
}
