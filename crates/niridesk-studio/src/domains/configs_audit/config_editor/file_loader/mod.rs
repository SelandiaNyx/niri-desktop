//! Category/search filtering, async file loader, dirty guard, and `LoaderHandles` for
//! `configs_audit::config_editor`.
//!
//! - **Submodules**:
//!   - `mod.rs`: `LoaderHandles`, `wire_file_loader`, buffer dirty tracking (`WeakRef`), and
//!     `connect_destroy` hook cleanup.
//!   - `weak_and_load.rs`: `WeakLoaderWidgets`, `format_display_config_path`,
//!     `resolve_editor_access_tier_copy`, and cycle-free async file loader.
//!   - `catalog_nav.rs`: `WeakNavWidgets`, category/search filtering, hooks wiring, and dirty
//!     discard confirmations.
//!   - `tests.rs`: Focused unit tests for path Bidi sanitization and single-language tier copy.
//! - **UI Design Freeze**: Preserves 100% identical widget tree, CSS classes, badges, tooltips,
//!   and `zh_CN`/`en_US` single-language copy.

mod catalog_nav;
mod weak_and_load;

#[cfg(test)]
mod tests;

use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_ipc::UiLocale;

use self::catalog_nav::{WeakNavWidgets, build_set_nav_controls_sensitive, wire_catalog_nav};
use self::weak_and_load::{WeakLoaderWidgets, build_load_selected_entry};
use super::super::ConfigsAuditHooks;
use super::editor_ui::EditorUi;
use crate::domains::DomainCoordinator;
use crate::runtime::StudioRuntime;

#[derive(Clone)]
pub(super) struct LoaderHandles {
    pub(super) load_selected_entry: Rc<dyn Fn(usize)>,
    pub(super) set_nav_controls_sensitive: Rc<dyn Fn(bool)>,
}

pub(super) fn wire_file_loader(
    ui: &EditorUi,
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    hooks: &ConfigsAuditHooks,
    loc: UiLocale,
) -> LoaderHandles {
    let nav = WeakNavWidgets {
        file_dd: ui.file_dd.downgrade(),
        config_search: ui.config_search.downgrade(),
        file_str_list: ui.file_str_list.downgrade(),
        match_count_badge: ui.match_count_badge.downgrade(),
        cat_btns: Rc::new(
            ui.cat_btns_rc
                .iter()
                .map(|(cat, btn)| (*cat, btn.downgrade()))
                .collect(),
        ),
    };
    let loader_widgets = WeakLoaderWidgets {
        editor_buffer: ui.editor_buffer.downgrade(),
        editor_view: ui.editor_view.downgrade(),
        file_desc_lbl: ui.file_desc_lbl.downgrade(),
        file_path_lbl: ui.file_path_lbl.downgrade(),
        btn_copy_path: ui.btn_copy_path.downgrade(),
        ro_badge: ui.ro_badge.downgrade(),
        backup_count_badge: ui.backup_count_badge.downgrade(),
        btn_diff: ui.btn_diff.downgrade(),
        btn_save: ui.btn_save.downgrade(),
        btn_validate: ui.btn_validate.downgrade(),
        btn_undo: ui.btn_undo.downgrade(),
        diff_buffer: ui.diff_buffer.downgrade(),
        diff_scroll: ui.diff_scroll.downgrade(),
        editor_status_lbl: ui.editor_status_lbl.downgrade(),
    };

    let set_nav_controls_sensitive = build_set_nav_controls_sensitive(&nav);

    {
        let buf_weak = ui.editor_buffer.downgrade();
        let loaded_c = Rc::clone(&ui.loaded_text);
        let sup_d = Rc::clone(&ui.suppress_dirty);
        let dirty_flag = Rc::clone(&coord.editor_dirty);
        let failed_c = Rc::clone(&ui.load_failed);
        ui.editor_buffer.connect_changed(move |_| {
            if sup_d.get() || failed_c.get() {
                return;
            }
            let Some(buf_c) = buf_weak.upgrade() else {
                return;
            };
            let cur = buf_c
                .text(&buf_c.start_iter(), &buf_c.end_iter(), false)
                .to_string();
            dirty_flag.set(cur != *loaded_c.borrow());
        });
    }

    let load_selected_entry = build_load_selected_entry(&loader_widgets, ui, runtime, coord, loc);
    wire_catalog_nav(ui, &nav, &load_selected_entry, runtime, coord, hooks, loc);

    {
        let reload_hook = Rc::clone(&hooks.reload_active_editor);
        let catalog_hook = Rc::clone(&hooks.refresh_editor_catalog);
        ui.card.connect_destroy(move |_| {
            *reload_hook.borrow_mut() = None;
            *catalog_hook.borrow_mut() = None;
        });
    }

    LoaderHandles {
        load_selected_entry,
        set_nav_controls_sensitive,
    }
}
