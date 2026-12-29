//! Rule list renderer (toggle, reorder priority, delete) and add-rule submit wiring for
//! `notifications_keybinds::notif_rules`.
//!
//! - **Owns**:
//!   - `NotifRulesUi` and `wire_rules_list_and_add` entry point preserving parent contract.
//!   - `sanitize.rs`: Bidi/control display sanitizer, weak widget bundles, and shared context.
//!   - `row_actions.rs`: Row builder, pure rule mutation helpers, and toggle/reorder/delete wiring.
//!   - `add_form.rs`: Cycle-free entry activation and add-rule submission handler.
//!   - `tests.rs`: Unit tests for display sanitization and raw-ID mutation invariants.
//! - **Explicitly does NOT touch**: Parent `mod.rs`, `helpers.rs`, `rules_card.rs`, `history_card.rs`,
//!   or backend persistence format (all rule IDs/names/regexes stay raw on the wire and in SQLite).
//! - **Safety & lifecycle boundaries**: Every GTK callback captures weak widget refs (`glib::WeakRef`)
//!   for sibling controls so `entry <-> btn_add_rule` cannot form a strong reference cycle; `rebuild_slot`
//!   is explicitly cleared on `rules_card` destroy; blocking SQLite I/O stays off the GTK main thread via
//!   `session`. A snapshot stays bound to the controls which displayed it.

mod add_form;
mod row_actions;
mod sanitize;
mod session;
#[cfg(test)]
mod tests;

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::NotificationRule;

use self::add_form::wire_add_rule_form;
use self::row_actions::build_rule_row;
use self::sanitize::{RebuildRulesFn, RuleListCtx};
pub(super) use self::sanitize::{RULE_ERROR_MAX_CHARS, sanitize_rule_display_text};
use crate::domains::{DomainCoordinator, build_list, clear_box_children};
use crate::runtime::StudioRuntime;

pub(super) struct NotifRulesUi<'a> {
    pub(super) rules_card: &'a gtk4::Box,
    pub(super) ro_tip: &'static str,
    pub(super) preview: &'a [NotificationRule],
    pub(super) form: &'a gtk4::Box,
    pub(super) body: &'a gtk4::Box,
    pub(super) rules_busy: &'a Rc<Cell<bool>>,
    pub(super) name_entry: &'a gtk4::Entry,
    pub(super) app_entry: &'a gtk4::Entry,
    pub(super) summary_entry: &'a gtk4::Entry,
    pub(super) action_dd: &'a gtk4::DropDown,
    pub(super) btn_add_rule: &'a gtk4::Button,
    pub(super) rules_status_lbl: &'a gtk4::Label,
    pub(super) rules_list_box: &'a gtk4::Box,
    pub(super) validate_inputs: &'a Rc<dyn Fn()>,
}

pub(super) fn wire_rules_list_and_add(
    ui: NotifRulesUi<'_>,
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    loc: UiLocale,
) {
    let rebuild_slot: Rc<RefCell<Option<RebuildRulesFn>>> = Rc::new(RefCell::new(None));
    let ctx = RuleListCtx {
        session: Rc::new(session::Session::new(&ui, loc)),
        busy: Rc::clone(ui.rules_busy),
        runtime: runtime.clone(),
        rebuild_slot: Rc::downgrade(&rebuild_slot),
        coord: coord.clone(),
        validate_inputs: Rc::downgrade(ui.validate_inputs),
        loc,
    };

    let rebuild_rules_fn: RebuildRulesFn = {
        let ui_preview = ui.preview.to_vec();
        let list_weak = ui.rules_list_box.downgrade();
        let ctx_rebuild = ctx.clone();
        let ro_tip = ui.ro_tip;

        Rc::new(move || {
            let Some(list_container) = list_weak.upgrade() else {
                return;
            };
            clear_box_children(&list_container);
            let source = ctx_rebuild.session.source.borrow().clone();
            let snapshot = source.as_ref().map_or(ui_preview.as_slice(), |s| s.rules());
            if source.is_none() && !ctx_rebuild.runtime.read_only_mode {
                return;
            }
            if snapshot.is_empty() {
                let empty_lbl = gtk4::Label::new(Some(tr(
                    ctx_rebuild.loc,
                    "当前暂无自定义通知过滤规则，可在上方输入应用或标题正则快速添加。",
                    "No custom notification rules configured yet. Add an application or summary rule above.",
                )));
                empty_lbl.add_css_class("nd-caption");
                empty_lbl.set_halign(gtk4::Align::Start);
                empty_lbl.set_wrap(true);
                list_container.append(&empty_lbl);
                return;
            }

            let total = snapshot.len();
            let rules_list = build_list();
            let page = ctx_rebuild.session.page_range(total);
            for (idx, rule) in snapshot.iter().enumerate().take(page.end).skip(page.start) {
                let row = build_rule_row(idx, total, rule, &ctx_rebuild, ro_tip);
                rules_list.append(&row);
            }
            list_container.append(&rules_list);
            ctx_rebuild.append_navigation(&list_container, total);
        })
    };

    *rebuild_slot.borrow_mut() = Some(Rc::clone(&rebuild_rules_fn));
    {
        // Clear the slot on card destroy so closures held inside it drop immediately.
        let slot_destroy = Rc::clone(&rebuild_slot);
        ui.rules_card.connect_destroy(move |_| {
            *slot_destroy.borrow_mut() = None;
        });
    }
    rebuild_rules_fn();

    (ui.validate_inputs)();
    // Keep strong ownership of `validate_inputs` only on entry `changed` signals; the closure
    // itself captures weak widget refs, so entries cannot leak through it.
    {
        let v = Rc::clone(ui.validate_inputs);
        ui.app_entry.connect_changed(move |_| v());
    }
    {
        let v = Rc::clone(ui.validate_inputs);
        ui.summary_entry.connect_changed(move |_| v());
    }

    ctx.wire_session();
    wire_add_rule_form(&ui, ctx);
}
