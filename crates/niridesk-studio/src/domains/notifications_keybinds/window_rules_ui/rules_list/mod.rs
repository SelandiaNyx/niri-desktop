//! Saved custom window rules list renderer (`wire_rules_list_builder`) with edit,
//! toggle, delete, and staged `niri validate` hot-reload.
//!
//! Decomposed into cohesive submodules:
//! - `weak_editor`: Weak GTK editor handles, Bidi/control display sanitizer, and finite ratio clamp.
//! - `row_build`: Individual rule `.nd-row.compact` builder preserving exact classes & a11y labels.
//! - `actions`: Edit form loader, shared `persist_rules_and_reload`, toggle switch, and delete dialog.
//! - `tests`: Bidi/control display sanitization and non-finite ratio clamping tests.
//!
//! - **Lifecycle invariant**: `rebuild_rules_fn` holds zero strong GTK widget refs, and
//!   `card.connect_destroy` clears `rebuild_slot`.

use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;

use super::composer_ui::{RebuildFn, RulesComposerUi};
use super::templates_helpers::format_rules_badge;
use crate::domains::{DomainCoordinator, build_list, clear_box_children};
use crate::runtime::StudioRuntime;

mod actions;
mod row_build;
mod weak_editor;

#[cfg(test)]
mod tests;

use weak_editor::WeakRuleEditorHandles;

pub(super) fn wire_rules_list_builder(
    ui: &RulesComposerUi,
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    loc: UiLocale,
) {
    let card = ui.card.clone();
    let editor = WeakRuleEditorHandles::from_composer_ui(ui);
    let rules_state = Rc::clone(&ui.rules_state);
    let rules_loading = Rc::clone(&ui.rules_loading);
    let editing_rule_id = Rc::clone(&ui.editing_rule_id);
    let save_busy = Rc::clone(&ui.save_busy);
    let niri_dir = ui.niri_dir.clone();
    let rebuild_slot = Rc::clone(&ui.rebuild_slot);
    let rebuild_slot_weak = ui.rebuild_slot_weak.clone();
    let reset_form_fn = Rc::clone(&ui.reset_form_fn);
    let validate_live_weak = Rc::downgrade(&ui.validate_live);
    let ro_tip = ui.ro_tip;

    let rebuild_rules_fn: RebuildFn = {
        let rt_base = runtime.clone();
        let coord_base = coord.clone();

        Rc::new(move || {
            let Some(list_w) = editor.list_weak.upgrade() else {
                return;
            };
            clear_box_children(&list_w);
            if rules_loading.get() {
                if let Some(bw) = editor.badge_weak.upgrade() {
                    bw.set_text(tr(loc, "读取中…", "Loading…"));
                }
                let loading_lbl = gtk4::Label::new(Some(tr(
                    loc,
                    "正在读取自定义窗口规则配置…",
                    "Loading custom window rules…",
                )));
                loading_lbl.add_css_class("nd-caption");
                loading_lbl.set_halign(gtk4::Align::Start);
                list_w.append(&loading_lbl);
                return;
            }
            let snapshot = rules_state.borrow().clone();
            if let Some(bw) = editor.badge_weak.upgrade() {
                bw.set_text(&format_rules_badge(&snapshot, loc));
            }

            if snapshot.is_empty() {
                let empty = gtk4::Label::new(Some(tr(
                    loc,
                    "当前暂无自定义窗口规则，可在上方填写应用正则与窗口属性后校验添加。",
                    "No custom window rules configured yet. Fill in an app regex and properties above.",
                )));
                empty.add_css_class("nd-caption");
                empty.set_halign(gtk4::Align::Start);
                empty.set_wrap(true);
                list_w.append(&empty);
                return;
            }

            let ro = rt_base.read_only_mode;
            let is_busy = save_busy.get();
            let rules_list = build_list();

            for rule in snapshot {
                let row = row_build::build_rule_row(
                    &rule,
                    &editor,
                    &rules_state,
                    &editing_rule_id,
                    &save_busy,
                    &niri_dir,
                    &rebuild_slot_weak,
                    &reset_form_fn,
                    &validate_live_weak,
                    &rt_base,
                    &coord_base,
                    ro,
                    is_busy,
                    ro_tip,
                    loc,
                );
                rules_list.append(&row);
            }
            list_w.append(&rules_list);
        })
    };

    *rebuild_slot.borrow_mut() = Some(Rc::clone(&rebuild_rules_fn));
    {
        let slot_destroy = Rc::clone(&rebuild_slot);
        card.connect_destroy(move |_| {
            *slot_destroy.borrow_mut() = None;
        });
    }
    rebuild_rules_fn();
}
