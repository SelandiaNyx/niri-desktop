//! Weak widget handle bundle and rebuild-slot helper for `"wallpapers-output-assign"`.
//!
//! - **What this file owns**: [`WeakAssignmentWidgets`] and [`AssignmentWidgets`] so
//!   `rebuild_outputs` closures and cross-subtab hooks never retain strong GTK references or create
//!   `button -> closure -> rebuild -> button` reference cycles.
//! - **Explicitly does NOT own**: Async persistence, IPC dispatch, or row construction.
//! - **Safety**: Zero `unsafe`, zero `.unwrap()`; `upgrade()` returns `None` cleanly if any widget
//!   has already been destroyed.

use gtk4::prelude::*;

use super::super::output_row::WeakRebuildFnSlot;

/// Weak references to the mutable widgets updated by `rebuild_outputs`.
#[derive(Clone)]
pub(super) struct WeakAssignmentWidgets {
    pub count_badge: glib::WeakRef<gtk4::Label>,
    pub banner_box: glib::WeakRef<gtk4::Box>,
    pub banner_lbl: glib::WeakRef<gtk4::Label>,
    pub outputs_list_box: glib::WeakRef<gtk4::Box>,
    pub sync_all_btn: glib::WeakRef<gtk4::Button>,
    pub indep_shuffle_btn: glib::WeakRef<gtk4::Button>,
}

/// Short-lived strong handles obtained strictly for the duration of one synchronous rebuild pass.
pub(super) struct AssignmentWidgets {
    pub count_badge: gtk4::Label,
    pub banner_box: gtk4::Box,
    pub banner_lbl: gtk4::Label,
    pub outputs_list_box: gtk4::Box,
    pub sync_all_btn: gtk4::Button,
    pub indep_shuffle_btn: gtk4::Button,
}

impl WeakAssignmentWidgets {
    pub(super) fn new(
        count_badge: &gtk4::Label,
        banner_box: &gtk4::Box,
        banner_lbl: &gtk4::Label,
        outputs_list_box: &gtk4::Box,
        sync_all_btn: &gtk4::Button,
        indep_shuffle_btn: &gtk4::Button,
    ) -> Self {
        Self {
            count_badge: count_badge.downgrade(),
            banner_box: banner_box.downgrade(),
            banner_lbl: banner_lbl.downgrade(),
            outputs_list_box: outputs_list_box.downgrade(),
            sync_all_btn: sync_all_btn.downgrade(),
            indep_shuffle_btn: indep_shuffle_btn.downgrade(),
        }
    }

    pub(super) fn upgrade(&self) -> Option<AssignmentWidgets> {
        Some(AssignmentWidgets {
            count_badge: self.count_badge.upgrade()?,
            banner_box: self.banner_box.upgrade()?,
            banner_lbl: self.banner_lbl.upgrade()?,
            outputs_list_box: self.outputs_list_box.upgrade()?,
            sync_all_btn: self.sync_all_btn.upgrade()?,
            indep_shuffle_btn: self.indep_shuffle_btn.upgrade()?,
        })
    }
}

/// Safely invokes the rebuild closure stored in a weak slot without extending widget lifetimes.
pub(super) fn invoke_rebuild(slot: &WeakRebuildFnSlot) {
    let cb = slot.upgrade().and_then(|s| s.borrow().clone());
    if let Some(f) = cb {
        f();
    }
}
