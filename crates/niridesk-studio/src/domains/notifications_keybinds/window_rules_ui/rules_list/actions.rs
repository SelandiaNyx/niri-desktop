//! Load verified rows into the local draft. Every mutating button submits
//! a single operation to the same versioned editor. Keep the previous
//! switch value authoritative until a confirmed write is read back.

use super::Editor;
use super::weak_editor::{WeakRuleEditorHandles, clamp_rule_ratio};
use crate::domains::set_disclosure_expanded;
use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_sys::{
    CustomWindowRule, MAX_WINDOW_RULE_COLUMN_PROPORTION, MAX_WINDOW_RULE_OPACITY,
    MIN_WINDOW_RULE_COLUMN_PROPORTION, MIN_WINDOW_RULE_OPACITY, window_rules::Mutation,
};
use std::rc::Rc;

pub(super) const DEFAULT_EDIT_OPACITY_RATIO: f64 = 0.90;
pub(super) const DEFAULT_EDIT_WIDTH_RATIO: f64 = 0.50;

pub(super) fn resolve_ratio_editor_state(
    value: Option<f32>,
    min: f32,
    max: f32,
    default_ratio: f64,
) -> (bool, f64, String) {
    match value {
        Some(raw) => {
            let clamped = clamp_rule_ratio(raw, min, max);
            (true, clamped, format!("{clamped:.2}"))
        }
        None => (false, default_ratio, format!("{default_ratio:.2}")),
    }
}

fn apply_ratio_editor_state(
    sw_w: &glib::WeakRef<gtk4::Switch>,
    sc_w: &glib::WeakRef<gtk4::Scale>,
    ro_w: &glib::WeakRef<gtk4::Label>,
    value: Option<f32>,
    min: f32,
    max: f32,
    default_ratio: f64,
) {
    let (active, scale_val, text) = resolve_ratio_editor_state(value, min, max, default_ratio);
    if let Some(w) = sw_w.upgrade() {
        w.set_active(active);
    }
    if let Some(w) = sc_w.upgrade() {
        w.set_value(scale_val);
        w.set_sensitive(active);
    }
    if let Some(w) = ro_w.upgrade() {
        w.set_text(&text);
    }
}

pub(super) fn wire_buttons(
    edit_btn: &gtk4::Button,
    delete: &gtk4::Button,
    toggle: &gtk4::Switch,
    rule: &CustomWindowRule,
    editor: &WeakRuleEditorHandles,
    owner: &Rc<Editor>,
) {
    let ticket = owner.ticket();
    let weak = Rc::downgrade(owner);
    let id = rule.id.clone();
    delete.connect_clicked(move |button| {
        if let Some(owner) = weak.upgrade().filter(|e| e.ready(ticket))
            && button.is_mapped()
            && button.is_sensitive()
        {
            owner.mutate(Mutation::Delete(id.clone()));
        }
    });

    let weak = Rc::downgrade(owner);
    let id = rule.id.clone();
    let enabled = rule.enabled;
    toggle.connect_state_set(move |sw, requested| {
        if requested != enabled
            && let Some(owner) = weak.upgrade().filter(|e| e.ready(ticket))
            && sw.is_mapped()
            && sw.is_sensitive()
        {
            owner.mutate(Mutation::SetEnabled(id.clone(), requested));
        }
        glib::Propagation::Stop
    });

    let weak = Rc::downgrade(owner);
    let rule_c = rule.clone();
    let ed = editor.clone();
    edit_btn.connect_clicked(move |button| {
        let Some(owner) = weak.upgrade().filter(|e| e.ready(ticket)) else {
            return;
        };
        if !button.is_mapped() || !button.is_sensitive() {
            return;
        }
        let loc = owner.loc();
        owner.edit(&rule_c);
        if let Some(d) = ed.builder_disc.upgrade() {
            set_disclosure_expanded(&d, true);
        }
        if let Some(w) = ed.name_entry.upgrade() {
            w.set_text(&rule_c.name);
        }
        if let Some(w) = ed.app_id_entry.upgrade() {
            w.set_text(&rule_c.app_id_regex);
            let _ = w.grab_focus();
        }
        if let Some(w) = ed.title_entry.upgrade() {
            w.set_text(rule_c.title_regex.as_deref().unwrap_or(""));
        }
        if let Some(w) = ed.workspace_entry.upgrade() {
            w.set_text(rule_c.open_on_workspace.as_deref().unwrap_or(""));
        }
        if let Some(w) = ed.floating_sw.upgrade() {
            w.set_active(rule_c.open_floating);
        }
        if let Some(w) = ed.maximized_sw.upgrade() {
            w.set_active(rule_c.open_maximized);
        }
        if let Some(w) = ed.fullscreen_sw.upgrade() {
            w.set_active(rule_c.open_fullscreen);
        }
        if let Some(w) = ed.privacy_sw.upgrade() {
            w.set_active(rule_c.block_out_from_screencast);
        }

        apply_ratio_editor_state(
            &ed.opacity_sw,
            &ed.opacity_scale,
            &ed.opacity_ro,
            rule_c.opacity,
            MIN_WINDOW_RULE_OPACITY,
            MAX_WINDOW_RULE_OPACITY,
            DEFAULT_EDIT_OPACITY_RATIO,
        );
        apply_ratio_editor_state(
            &ed.width_sw,
            &ed.width_scale,
            &ed.width_ro,
            rule_c.default_column_width_proportion,
            MIN_WINDOW_RULE_COLUMN_PROPORTION,
            MAX_WINDOW_RULE_COLUMN_PROPORTION,
            DEFAULT_EDIT_WIDTH_RATIO,
        );

        if let Some(w) = ed.btn_save_rule.upgrade() {
            w.set_label(tr(loc, "检查更改", "Review changes"));
        }
        if let Some(w) = ed.btn_cancel_edit.upgrade() {
            w.set_visible(true);
        }
        if let Some(w) = ed.status_lbl.upgrade() {
            w.remove_css_class("error");
            w.set_text(tr(
                loc,
                "正在编辑所选规则，请在保存前检查更改。",
                "Review the selected rule before saving your changes.",
            ));
        }
    });
}
