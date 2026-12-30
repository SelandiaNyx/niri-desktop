//! Weak-referenced reset, cancel, live regex validation, and starter template signal wiring
//! for `window_rules_ui::composer_ui`.
//!
//! - **Cycle prevention**: `reset_form_fn`, `btn_cancel_edit.connect_clicked`,
//!   `validate_live`, and starter template button handlers hold only `glib::WeakRef` handles
//!   so tearing down the `"niri-window-rules"` card releases every GTK widget cleanly.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::validate_window_rule_regex;

use super::super::templates_helpers::{WindowRuleTemplate, format_template_applied_status};
use super::weak_handles::{
    STATUS_DISPLAY_MAX_CHARS, WeakComposerWidgets, apply_template_to_widgets,
    reset_composer_widgets, sanitize_composer_display_text,
};

/// Build `reset_form_fn` using weak widget handles to avoid cycling with `btn_cancel_edit`.
pub(super) fn build_reset_form_fn(
    weak: &WeakComposerWidgets,
    editing_rule_id: &Rc<RefCell<Option<String>>>,
    loc: UiLocale,
) -> Rc<dyn Fn()> {
    let edit_id = Rc::clone(editing_rule_id);
    let weak_cb = weak.clone();
    Rc::new(move || {
        *edit_id.borrow_mut() = None;
        reset_composer_widgets(&weak_cb, loc);
    })
}

/// Wire the Cancel Edit button to reset the form and restore `default_hint`.
pub(super) fn wire_cancel_button(
    btn_cancel_edit: &gtk4::Button,
    status_lbl: &gtk4::Label,
    reset_form_fn: &Rc<dyn Fn()>,
    default_hint: &'static str,
) {
    let rst = Rc::clone(reset_form_fn);
    let st_weak = status_lbl.downgrade();
    btn_cancel_edit.connect_clicked(move |_| {
        rst();
        if let Some(st) = st_weak.upgrade() {
            st.remove_css_class("error");
            st.set_text(default_hint);
        }
    });
}

/// Shared gating context for [`build_and_wire_live_validation`].
pub(super) struct LiveValidationCtx<'a> {
    pub(super) save_busy: &'a Rc<Cell<bool>>,
    pub(super) rules_loading: &'a Rc<Cell<bool>>,
    pub(super) read_only: bool,
    pub(super) default_hint: &'static str,
    pub(super) loc: UiLocale,
}

/// Build and attach live regex validation on `app_id_entry` and `title_entry`.
///
/// Raw entry text is validated directly against `validate_window_rule_regex` without display
/// sanitization so KDL regex semantics stay exact.
pub(super) fn build_and_wire_live_validation(
    weak: &WeakComposerWidgets,
    app_id_entry: &gtk4::Entry,
    title_entry: &gtk4::Entry,
    ctx: LiveValidationCtx<'_>,
) -> Rc<dyn Fn()> {
    let ae_v = weak.app_id_entry.clone();
    let te_v = weak.title_entry.clone();
    let st_v = weak.status_lbl.clone();
    let btn_v = weak.btn_save_rule.clone();
    let busy_v = Rc::clone(ctx.save_busy);
    let loading_v = Rc::clone(ctx.rules_loading);
    let read_only = ctx.read_only;
    let default_hint = ctx.default_hint;
    let loc = ctx.loc;

    let validate_live: Rc<dyn Fn()> = Rc::new(move || {
        let (Some(ae), Some(te), Some(st), Some(btn)) = (
            ae_v.upgrade(),
            te_v.upgrade(),
            st_v.upgrade(),
            btn_v.upgrade(),
        ) else {
            return;
        };
        let app_pat = ae.text().trim().to_string();
        let title_pat = te.text().trim().to_string();
        let app_ok = app_pat.is_empty() || validate_window_rule_regex(&app_pat).is_ok();
        let title_ok = title_pat.is_empty() || validate_window_rule_regex(&title_pat).is_ok();

        if app_ok {
            ae.remove_css_class("error");
        } else {
            ae.add_css_class("error");
        }
        if title_ok {
            te.remove_css_class("error");
        } else {
            te.add_css_class("error");
        }

        if !app_ok || !title_ok {
            st.add_css_class("error");
            st.set_text(tr(
                loc,
                "窗口正则语法无效，请检查括号、方括号或重复限定符。",
                "Check brackets, parentheses and quantifiers in the regular expression.",
            ));
            btn.set_sensitive(false);
        } else {
            st.remove_css_class("error");
            if !busy_v.get() {
                st.set_text(default_hint);
            }
            btn.set_sensitive(
                !read_only && !loading_v.get() && !busy_v.get() && !app_pat.is_empty(),
            );
        }
    });

    validate_live();
    {
        let v = Rc::clone(&validate_live);
        app_id_entry.connect_changed(move |_| v());
    }
    {
        let v = Rc::clone(&validate_live);
        title_entry.connect_changed(move |_| v());
    }
    validate_live
}

/// Wire the 1-click starter template buttons to pre-fill the composer cleanly while preserving
/// `niri validate` gating and holding only weak widget references.
pub(super) fn wire_template_buttons(
    template_buttons: Vec<(WindowRuleTemplate, gtk4::Button)>,
    weak: &WeakComposerWidgets,
    editing_rule_id: &Rc<RefCell<Option<String>>>,
    validate_live: &Rc<dyn Fn()>,
    save_busy: &Rc<Cell<bool>>,
    read_only: bool,
    loc: UiLocale,
) {
    for (tpl, tpl_btn) in template_buttons {
        let edit_id = Rc::clone(editing_rule_id);
        let weak_cb = weak.clone();
        let val_tpl = Rc::clone(validate_live);
        let busy = Rc::clone(save_busy);

        tpl_btn.connect_clicked(move |_| {
            if read_only || busy.get() {
                return;
            }
            *edit_id.borrow_mut() = None;
            apply_template_to_widgets(&weak_cb, tpl, read_only, loc);
            val_tpl();
            if let Some(st_lbl) = weak_cb.status_lbl.upgrade() {
                st_lbl.remove_css_class("error");
                let status = sanitize_composer_display_text(
                    &format_template_applied_status(tpl, loc),
                    STATUS_DISPLAY_MAX_CHARS,
                );
                st_lbl.set_text(&status);
            }
            if let Some(ae) = weak_cb.app_id_entry.upgrade() {
                let _ = ae.grab_focus();
            }
        });
    }
}
