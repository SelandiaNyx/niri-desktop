//! Card `"keybinds-table"` assembly for Domain 9 Sub-Tab 2 (`"keybinds"`).
//!
//! - **Submodule layout**:
//!   - `form_widgets.rs` — Collapsible custom-keybind form builder and cycle-free
//!     `WeakKeybindFormWidgets` handle bundle.
//!   - `save_handler.rs` — Validated async save/re-parse/reload handler using weak refs.
//!   - `sanitize.rs` — Bidi/control display sanitization for backend error/warning text.
//!   - `tests.rs` — Unit tests for sanitization, error formatting, and raw KDL preservation.
//! - **What this file owns**: Assembling the card layout, wiring `custom_rows` and
//!   `matrix_render`, async initial load, `connect_destroy` cycle cleanup, and
//!   `coord.inspect_keybind_hook`.
//! - **Explicitly does NOT touch**: Core `conf/binds/*.kdl` files, notification rules, or window
//!   rules.

mod form_widgets;
mod sanitize;
mod save_handler;
#[cfg(test)]
mod tests;

pub(super) use self::sanitize::{
    KEYBIND_ERROR_MAX_CHARS, format_save_warnings_message, sanitize_keybind_display_text,
};

use std::cell::{Cell, RefCell};
use std::path::Path;
use std::rc::Rc;

use gtk4::glib;
use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{CustomKeybindEntry, NiriKeybind, load_custom_keybinds};

use super::custom_rows::{CustomRowsCtx, RebuildCustomRowsFn, build_rebuild_custom_rows_fn};
use super::helpers::format_keybinds_badge;
use super::matrix_render::{
    CatButtonsState, MatrixRenderCtx, RefreshKeybindsSlot, build_rebuild_cat_pills_fn,
    build_refresh_keybinds_fn,
};
use self::form_widgets::{
    WeakKeybindFormWidgets, build_custom_keybind_form, build_update_conflict_hint_fn,
};
use self::save_handler::{SaveHandlerCtx, wire_save_custom_handler};
use crate::domains::{DomainCoordinator, build_section_card, set_pill_active};
use crate::runtime::{StudioInitialData, StudioRuntime};

/// Build Card `"keybinds-table"` for Sub-Tab 2 (`"keybinds"`).
pub(in crate::domains::notifications_keybinds) fn build_keybinds_matrix_card(
    runtime: &StudioRuntime,
    initial: &StudioInitialData,
    coord: &DomainCoordinator,
    hero_badge: &gtk4::Label,
    loc: UiLocale,
) -> gtk4::Box {
    let ro_tip = tr(loc, "只读预览模式", "Read-only preview");
    let (kb_card, kb_hdr, kb_body) = build_section_card(
        tr(loc, "全局快捷键可视化速查矩阵", "Visual Global Keybind Matrix"),
        Some(tr(
            loc,
            "实时解析 config.kdl 及所有模块化绑定文件，支持按按键组合、动作说明与分类即时检索。",
            "Live-parsed from config.kdl and modular keybind files; filter instantaneously by chord, action, or category.",
        )),
    );
    kb_card.set_vexpand(true);
    kb_body.set_vexpand(true);

    let init_badge_txt = format_keybinds_badge(initial.keybinds.len(), initial.keybinds.len(), loc);
    let kb_count_badge = gtk4::Label::new(Some(&init_badge_txt));
    kb_count_badge.add_css_class("nd-badge");
    kb_count_badge.add_css_class("nd-tabular");
    kb_hdr.append(&kb_count_badge);

    // Custom Keybind Manager (`conf/custom-binds.kdl`) — loaded asynchronously off the GTK main thread.
    let niri_root_cfg = runtime.niri_root_config.clone();
    let niri_dir = niri_root_cfg
        .parent()
        .unwrap_or_else(|| Path::new("."))
        .to_path_buf();
    let custom_binds_state: Rc<RefCell<Vec<CustomKeybindEntry>>> = Rc::new(RefCell::new(Vec::new()));
    let custom_loading = Rc::new(Cell::new(true));
    let custom_save_busy = Rc::new(Cell::new(false));
    let show_all_keybinds = Rc::new(Cell::new(false));

    let form = build_custom_keybind_form(loc, runtime.read_only_mode, ro_tip);
    let weak_widgets = WeakKeybindFormWidgets::from_form(&form, hero_badge);
    kb_body.append(&form.expander);

    let kb_search = gtk4::SearchEntry::builder()
        .placeholder_text(tr(
            loc,
            "搜索快捷键或功能（如：Mod+Space、截图、工作区、Alacritty）",
            "Search key chord or action (e.g. Mod+Space, screenshot, workspace, Alacritty)",
        ))
        .hexpand(true)
        .build();
    kb_search.set_search_delay(160);
    kb_search.update_property(&[gtk4::accessible::Property::Label(tr(
        loc,
        "搜索全局快捷键",
        "Search global keybinds",
    ))]);
    kb_body.append(&kb_search);

    let cat_pills_flow = gtk4::FlowBox::builder()
        .selection_mode(gtk4::SelectionMode::None)
        .max_children_per_line(8)
        .column_spacing(6)
        .row_spacing(6)
        .build();
    kb_body.append(&cat_pills_flow);

    let selected_cat: Rc<RefCell<Option<String>>> = Rc::new(RefCell::new(None));
    let cat_buttons_state: CatButtonsState = Rc::new(RefCell::new(Vec::new()));

    let kb_scroll = gtk4::ScrolledWindow::builder()
        .hscrollbar_policy(gtk4::PolicyType::Never)
        .vscrollbar_policy(gtk4::PolicyType::Automatic)
        .min_content_height(440)
        .hexpand(true)
        .vexpand(true)
        .build();
    let kb_rows_box = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    kb_rows_box.set_hexpand(true);
    kb_scroll.set_child(Some(&kb_rows_box));
    kb_body.append(&kb_scroll);

    let all_binds_state: Rc<RefCell<Vec<NiriKeybind>>> =
        Rc::new(RefCell::new(initial.keybinds.clone()));

    let update_conflict_hint_fn = build_update_conflict_hint_fn(
        weak_widgets.clone(),
        Rc::clone(&all_binds_state),
        Rc::clone(&custom_binds_state),
        loc,
    );
    {
        let u_fn = Rc::clone(&update_conflict_hint_fn);
        form.chord_entry.connect_changed(move |_| u_fn());
    }

    let refresh_keybinds_slot: RefreshKeybindsSlot = Rc::new(RefCell::new(None));
    let refresh_keybinds_weak = Rc::downgrade(&refresh_keybinds_slot);
    let refresh_keybinds_fn = build_refresh_keybinds_fn(MatrixRenderCtx {
        all_binds_state: Rc::clone(&all_binds_state),
        kb_search: kb_search.clone(),
        selected_cat: Rc::clone(&selected_cat),
        show_all_keybinds,
        kb_rows_box,
        kb_count_badge,
        refresh_keybinds_weak,
        loc,
    });
    *refresh_keybinds_slot.borrow_mut() = Some(Rc::clone(&refresh_keybinds_fn));

    let rebuild_cat_pills_fn = build_rebuild_cat_pills_fn(
        Rc::clone(&all_binds_state),
        cat_pills_flow,
        Rc::clone(&selected_cat),
        Rc::clone(&cat_buttons_state),
        Rc::clone(&refresh_keybinds_fn),
        loc,
    );

    rebuild_cat_pills_fn();
    refresh_keybinds_fn();

    let custom_rows_slot: Rc<RefCell<Option<RebuildCustomRowsFn>>> = Rc::new(RefCell::new(None));
    let custom_rows_slot_weak = Rc::downgrade(&custom_rows_slot);

    let rebuild_custom_rows_fn = build_rebuild_custom_rows_fn(CustomRowsCtx {
        custom_list_box: form.custom_list_box,
        custom_binds_state: Rc::clone(&custom_binds_state),
        custom_loading: Rc::clone(&custom_loading),
        runtime: runtime.clone(),
        coord: coord.clone(),
        custom_status_lbl: form.status_lbl,
        custom_save_busy: Rc::clone(&custom_save_busy),
        btn_save_custom: form.btn_save.clone(),
        all_binds_state: Rc::clone(&all_binds_state),
        hero_badge: hero_badge.clone(),
        rebuild_cat_pills_fn: Rc::clone(&rebuild_cat_pills_fn),
        refresh_keybinds_fn: Rc::clone(&refresh_keybinds_fn),
        update_conflict_hint_fn: Rc::clone(&update_conflict_hint_fn),
        custom_rows_slot_weak: custom_rows_slot_weak.clone(),
        niri_dir: niri_dir.clone(),
        niri_root_cfg: niri_root_cfg.clone(),
        loc,
        ro_tip,
    });
    *custom_rows_slot.borrow_mut() = Some(Rc::clone(&rebuild_custom_rows_fn));

    let search_sig_id: Rc<RefCell<Option<glib::SignalHandlerId>>> = Rc::new(RefCell::new(None));
    {
        let custom_slot_destroy = Rc::clone(&custom_rows_slot);
        let refresh_slot_destroy = Rc::clone(&refresh_keybinds_slot);
        let kb_search_destroy = kb_search.downgrade();
        let search_sig_destroy = Rc::clone(&search_sig_id);
        let cat_btns_destroy = Rc::clone(&cat_buttons_state);
        kb_card.connect_destroy(move |_| {
            if let Ok(mut slot) = custom_slot_destroy.try_borrow_mut() {
                *slot = None;
            }
            if let Ok(mut slot) = refresh_slot_destroy.try_borrow_mut() {
                *slot = None;
            }
            // Break the `kb_search -> connect_search_changed -> refresh_keybinds_fn -> kb_search`
            // cycle and the `cat_buttons_state <-> pill button` cycle without editing sibling files.
            if let Some(search) = kb_search_destroy.upgrade()
                && let Ok(mut sig_opt) = search_sig_destroy.try_borrow_mut()
                && let Some(sig) = sig_opt.take()
            {
                search.disconnect(sig);
            }
            if let Ok(mut btns) = cat_btns_destroy.try_borrow_mut() {
                btns.clear();
            }
        });
    }
    rebuild_custom_rows_fn();

    // Load custom keybinds asynchronously off the GTK main thread.
    {
        let dir_init = niri_dir.clone();
        let custom_init = Rc::clone(&custom_binds_state);
        let loading_init = Rc::clone(&custom_loading);
        let busy_init = Rc::clone(&custom_save_busy);
        let save_init = form.btn_save.downgrade();
        let slot_init = custom_rows_slot_weak.clone();
        let conflict_init = Rc::clone(&update_conflict_hint_fn);
        let ro_init = runtime.read_only_mode;
        coord.spawn_scoped(
            runtime,
            async move {
                tokio::task::spawn_blocking(move || load_custom_keybinds(&dir_init))
                    .await
                    .unwrap_or_default()
            },
            move |loaded| {
                loading_init.set(false);
                *custom_init.borrow_mut() = loaded;
                if let Some(sb) = save_init.upgrade() {
                    sb.set_sensitive(!ro_init && !busy_init.get());
                }
                let cb = slot_init.upgrade().and_then(|s| s.borrow().clone());
                if let Some(cb) = cb {
                    cb();
                }
                conflict_init();
            },
        );
    }

    for entry in [&form.chord_entry, &form.cmd_entry, &form.title_entry] {
        let save_weak = form.btn_save.downgrade();
        entry.connect_activate(move |_| {
            if let Some(save_act) = save_weak.upgrade()
                && save_act.is_sensitive()
            {
                save_act.emit_clicked();
            }
        });
    }

    wire_save_custom_handler(
        &form.btn_save,
        SaveHandlerCtx {
            runtime: runtime.clone(),
            coord: coord.clone(),
            widgets: weak_widgets,
            custom_binds_state,
            custom_loading,
            custom_save_busy,
            all_binds_state,
            rebuild_cat_pills_fn,
            refresh_keybinds_fn: Rc::clone(&refresh_keybinds_fn),
            update_conflict_hint_fn,
            custom_rows_slot_weak,
            niri_dir,
            niri_root_cfg,
            loc,
        },
    );

    {
        let rf = refresh_keybinds_fn;
        let id = kb_search.connect_search_changed(move |_| rf());
        *search_sig_id.borrow_mut() = Some(id);
    }

    // Hook for `Ctrl+K` JumpAction::InspectKeybind — holds weak refs so destroyed cards never leak.
    {
        let search_hook_weak = kb_search.downgrade();
        let sel_ref = selected_cat;
        let all_btns_weak = Rc::downgrade(&cat_buttons_state);
        let coord_c = coord.clone();
        *coord.inspect_keybind_hook.borrow_mut() = Some(Rc::new(move |chord: &str| {
            let Some(search_hook_entry) = search_hook_weak.upgrade() else {
                return;
            };
            *sel_ref.borrow_mut() = None;
            if let Some(all_btns) = all_btns_weak.upgrade() {
                for (opt_k, b) in all_btns.borrow().iter() {
                    set_pill_active(b, opt_k.is_none());
                }
            }
            search_hook_entry.set_text(chord);
            coord_c.navigate_to(
                niridesk_ipc::StudioTab::NotificationsKeybinds,
                "keybinds-table",
            );
        }));
    }

    kb_card
}
