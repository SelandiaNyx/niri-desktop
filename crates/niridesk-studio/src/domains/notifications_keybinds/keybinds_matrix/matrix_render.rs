//! Searchable `<kbd>` global keybind matrix renderer and category filter pill builder.
//!
//! - **What this file owns**: Rendering filtered `NiriKeybind` rows (capped at
//!   `INITIAL_KEYBIND_CAP` with an explicit "Show All" expansion) and rebuilding localized category
//!   filter pills.
//! - **Explicitly does NOT touch**: Custom keybind persistence or Niri IPC reloads.

use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{NiriKeybind, search_keybinds};

use super::helpers::{INITIAL_KEYBIND_CAP, format_keybinds_badge};
use crate::domains::notifications_keybinds::set_flow_children_unfocusable;
use crate::domains::{
    build_list, clear_box_children, configure_ellipsize, make_pill_button, set_pill_active,
};
use crate::i18n_helpers::{
    localize_keybind_category, localize_keybind_title, localize_keychord_badge,
};

pub(super) type CatButtonsState = Rc<RefCell<Vec<(Option<String>, gtk4::Button)>>>;
pub(super) type RefreshKeybindsFn = Rc<dyn Fn()>;
pub(super) type RefreshKeybindsSlot = Rc<RefCell<Option<RefreshKeybindsFn>>>;
pub(super) type RefreshKeybindsWeak = Weak<RefCell<Option<RefreshKeybindsFn>>>;

pub(super) struct MatrixRenderCtx {
    pub(super) all_binds_state: Rc<RefCell<Vec<NiriKeybind>>>,
    pub(super) kb_search: gtk4::SearchEntry,
    pub(super) selected_cat: Rc<RefCell<Option<String>>>,
    pub(super) show_all_keybinds: Rc<Cell<bool>>,
    pub(super) kb_rows_box: gtk4::Box,
    pub(super) kb_count_badge: gtk4::Label,
    pub(super) refresh_keybinds_weak: RefreshKeybindsWeak,
    pub(super) loc: UiLocale,
}

pub(super) fn build_refresh_keybinds_fn(ctx: MatrixRenderCtx) -> Rc<dyn Fn()> {
    let binds_ref = ctx.all_binds_state;
    let search_w = ctx.kb_search.downgrade();
    let cat_ref = ctx.selected_cat;
    let show_all_ref = ctx.show_all_keybinds;
    let rows_weak = ctx.kb_rows_box.downgrade();
    let count_weak = ctx.kb_count_badge.downgrade();
    let self_slot_weak = ctx.refresh_keybinds_weak;
    let loc = ctx.loc;

    Rc::new(move || {
        let Some(rows_container) = rows_weak.upgrade() else {
            return;
        };
        clear_box_children(&rows_container);
        let binds_guard = binds_ref.borrow();
        let q = search_w
            .upgrade()
            .map(|s| s.text().to_string())
            .unwrap_or_default();
        let q_trim = q.trim();
        let active_cat = cat_ref.borrow().clone();

        let q_lower = q_trim.to_lowercase();
        let base_hits: Vec<&NiriKeybind> = if q_trim.is_empty() {
            binds_guard.iter().collect()
        } else {
            let raw_matched = search_keybinds(&binds_guard, q_trim);
            binds_guard
                .iter()
                .filter(|kb| {
                    raw_matched.iter().any(|m| std::ptr::eq(*m, *kb))
                        || localize_keybind_title(kb, loc)
                            .to_lowercase()
                            .contains(&q_lower)
                        || localize_keybind_category(&kb.category, loc)
                            .to_lowercase()
                            .contains(&q_lower)
                })
                .collect()
        };

        let filtered: Vec<&NiriKeybind> = base_hits
            .into_iter()
            .filter(|kb| match active_cat {
                Some(ref wanted) => &localize_keybind_category(&kb.category, loc) == wanted,
                None => true,
            })
            .collect();

        let total_filtered = filtered.len();
        let badge_str = format_keybinds_badge(total_filtered, binds_guard.len(), loc);
        if let Some(count_lbl) = count_weak.upgrade() {
            count_lbl.set_text(&badge_str);
        }

        if filtered.is_empty() {
            let empty = gtk4::Label::new(Some(tr(
                loc,
                "未找到匹配的快捷键组合，请尝试更换搜索词或切换分类。",
                "No matching keyboard shortcuts found. Try another search query or category.",
            )));
            empty.add_css_class("nd-caption");
            empty.set_halign(gtk4::Align::Start);
            rows_container.append(&empty);
            return;
        }

        let show_all = show_all_ref.get();
        let visible_count = if show_all {
            total_filtered
        } else {
            total_filtered.min(INITIAL_KEYBIND_CAP)
        };

        let kb_list = build_list();
        for kb in filtered.into_iter().take(visible_count) {
            let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
            row.add_css_class("nd-row");
            row.add_css_class("compact");
            row.set_hexpand(true);

            let chord_txt = localize_keychord_badge(&kb.chord, loc);
            let kbd_lbl = gtk4::Label::new(Some(&chord_txt));
            kbd_lbl.add_css_class("nd-kbd");
            kbd_lbl.add_css_class("nd-tabular");
            kbd_lbl.set_valign(gtk4::Align::Center);

            let title_txt = localize_keybind_title(kb, loc);
            let title_lbl = gtk4::Label::new(Some(&title_txt));
            title_lbl.add_css_class("nd-row-title");
            title_lbl.set_halign(gtk4::Align::Start);
            title_lbl.set_hexpand(true);
            configure_ellipsize(&title_lbl, 46);

            row.append(&kbd_lbl);
            row.append(&title_lbl);

            if kb.allow_when_locked {
                let lock_badge = gtk4::Label::new(Some(tr(loc, "锁屏可用", "Allowed Locked")));
                lock_badge.add_css_class("nd-badge");
                lock_badge.add_css_class("nd-badge-ok");
                lock_badge.set_valign(gtk4::Align::Center);
                row.append(&lock_badge);
            }

            let cat_badge = gtk4::Label::new(Some(&localize_keybind_category(&kb.category, loc)));
            cat_badge.add_css_class("nd-badge");
            cat_badge.set_valign(gtk4::Align::Center);
            row.append(&cat_badge);

            let fname = kb
                .source_file
                .file_name()
                .and_then(|s| s.to_str())
                .filter(|s| s.ends_with(".kdl"))
                .unwrap_or("binds.kdl");
            let src_badge = gtk4::Label::new(Some(&format!("{fname} #{}", kb.line)));
            src_badge.add_css_class("nd-caption");
            src_badge.add_css_class("nd-tabular");
            src_badge.set_valign(gtk4::Align::Center);
            row.append(&src_badge);

            kb_list.append(&row);
        }
        rows_container.append(&kb_list);

        if total_filtered > visible_count {
            let foot_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
            foot_row.set_hexpand(true);
            let note_txt = if loc.is_zh() {
                format!("仅显示前 {visible_count} / {total_filtered} 项快捷键")
            } else {
                format!("Showing first {visible_count} / {total_filtered} shortcuts")
            };
            let note_lbl = gtk4::Label::new(Some(&note_txt));
            note_lbl.add_css_class("nd-caption");
            note_lbl.set_hexpand(true);
            note_lbl.set_halign(gtk4::Align::Start);
            let btn_show_all = make_pill_button(tr(loc, "显示全部", "Show All"), false);
            let show_all_c = Rc::clone(&show_all_ref);
            let slot_c = self_slot_weak.clone();
            btn_show_all.connect_clicked(move |_| {
                show_all_c.set(true);
                // Clone callback and drop `RefCell` borrow before calling so re-entrant teardown never panics.
                let cb = slot_c.upgrade().and_then(|slot| slot.borrow().clone());
                if let Some(cb) = cb {
                    cb();
                }
            });
            foot_row.append(&note_lbl);
            foot_row.append(&btn_show_all);
            rows_container.append(&foot_row);
        }
    })
}

pub(super) fn build_rebuild_cat_pills_fn(
    all_binds_state: Rc<RefCell<Vec<NiriKeybind>>>,
    cat_pills_flow: gtk4::FlowBox,
    selected_cat: Rc<RefCell<Option<String>>>,
    cat_buttons_state: CatButtonsState,
    refresh_keybinds_fn: Rc<dyn Fn()>,
    loc: UiLocale,
) -> Rc<dyn Fn()> {
    Rc::new(move || {
        while let Some(child) = cat_pills_flow.first_child() {
            cat_pills_flow.remove(&child);
        }
        cat_buttons_state.borrow_mut().clear();

        let mut cat_labels: Vec<String> = Vec::new();
        for kb in all_binds_state.borrow().iter() {
            let lbl = localize_keybind_category(&kb.category, loc);
            if !cat_labels.contains(&lbl) {
                cat_labels.push(lbl);
            }
        }

        {
            let mut cur_sel = selected_cat.borrow_mut();
            if let Some(ref active) = *cur_sel
                && !cat_labels.contains(active)
            {
                *cur_sel = None;
            }
        }

        let cur_active = selected_cat.borrow().clone();
        let all_cat_btn =
            make_pill_button(tr(loc, "全部分类", "All Categories"), cur_active.is_none());
        cat_pills_flow.insert(&all_cat_btn, -1);
        cat_buttons_state.borrow_mut().push((None, all_cat_btn));

        for cat_lbl in &cat_labels {
            let active = cur_active.as_deref() == Some(cat_lbl.as_str());
            let b = make_pill_button(cat_lbl, active);
            cat_pills_flow.insert(&b, -1);
            cat_buttons_state
                .borrow_mut()
                .push((Some(cat_lbl.clone()), b));
        }

        set_flow_children_unfocusable(&cat_pills_flow);

        let snapshot_btns = cat_buttons_state.borrow().clone();
        for (cat_opt, btn) in snapshot_btns {
            let chosen = cat_opt;
            let sel_c = Rc::clone(&selected_cat);
            let btns_c = Rc::clone(&cat_buttons_state);
            let rf_c = Rc::clone(&refresh_keybinds_fn);
            btn.connect_clicked(move |_| {
                *sel_c.borrow_mut() = chosen.clone();
                for (opt_k, b) in btns_c.borrow().iter() {
                    set_pill_active(b, *opt_k == chosen);
                }
                rf_c();
            });
        }
    })
}
