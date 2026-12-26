//! Shared lifecycle and predicate helpers for Flatpak inspector header actions.
//!
//! - **What this file owns**: `can_update_all`, `is_same_selected_app`, `set_button_sensitive`,
//!   and `sync_update_all_button`.
//! - **Explicitly does NOT touch**: Never spawns Flatpak subprocesses or constructs widgets.
//! - **Fault-isolation invariant**: Always upgrades `glib::WeakRef` handles before
//!   mutating UI state so destroyed inspector rows and toolbars never panic or leak cycles.

use gtk4::prelude::*;
use niridesk_sys::{FlatpakAppsReport, FlatpakScope};

/// Return whether the `Update All` button should be enabled for the current mode and report.
pub(super) fn can_update_all(read_only_mode: bool, report: &FlatpakAppsReport) -> bool {
    !read_only_mode && report.flatpak_installed && !report.apps.is_empty()
}

/// Check whether `selected` still refers to the exact `(app_id, scope)` pair that started an op.
pub(super) fn is_same_selected_app(
    selected: Option<&(String, FlatpakScope)>,
    app_id: &str,
    scope: FlatpakScope,
) -> bool {
    selected.is_some_and(|(id, sc)| id == app_id && *sc == scope)
}

/// Update sensitivity on a weakly referenced button if it is still alive.
pub(super) fn set_button_sensitive(btn_w: &glib::WeakRef<gtk4::Button>, sensitive: bool) {
    if let Some(b) = btn_w.upgrade() {
        b.set_sensitive(sensitive);
    }
}

/// Recompute and apply `Update All` sensitivity when the button reference is still alive.
pub(super) fn sync_update_all_button(
    update_w: &glib::WeakRef<gtk4::Button>,
    read_only_mode: bool,
    report: &FlatpakAppsReport,
) {
    if let Some(b) = update_w.upgrade() {
        b.set_sensitive(can_update_all(read_only_mode, report));
    }
}
