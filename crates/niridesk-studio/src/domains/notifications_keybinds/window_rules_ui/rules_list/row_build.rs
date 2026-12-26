//! Individual saved custom window rule `.nd-row.compact` builder with Bidi-safe display labels
//! and attribute badge `FlowBox`.

use std::cell::RefCell;
use std::path::Path;
use std::rc::{Rc, Weak};

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{
    CustomWindowRule, MAX_WINDOW_RULE_COLUMN_PROPORTION, MAX_WINDOW_RULE_OPACITY,
    MIN_WINDOW_RULE_COLUMN_PROPORTION, MIN_WINDOW_RULE_OPACITY,
};

use super::actions::{wire_delete_button, wire_edit_button, wire_toggle_switch};
use super::weak_editor::{
    WeakRuleEditorHandles, clamp_rule_ratio_f32, resolve_rule_display_title,
    sanitize_rule_display_text,
};
use crate::domains::notifications_keybinds::set_flow_children_unfocusable;
use crate::domains::notifications_keybinds::window_rules_ui::composer_ui::RebuildFn;
use crate::domains::notifications_keybinds::window_rules_ui::templates_helpers::{
    format_opacity_badge, format_width_badge, format_workspace_badge,
};
use crate::domains::{DomainCoordinator, configure_ellipsize, make_pill_button, set_pointer};
use crate::runtime::StudioRuntime;

const MAX_RULE_TITLE_DISPLAY_CHARS: usize = 96;
const MAX_RULE_PATTERN_DISPLAY_CHARS: usize = 128;

// Single internal call site (`rules_list::mod`); passes 15 distinct rule/editor/runtime/callback handles directly.
#[allow(clippy::too_many_arguments)]
pub(super) fn build_rule_row(
    rule: &CustomWindowRule,
    editor: &WeakRuleEditorHandles,
    rules_state: &Rc<RefCell<Vec<CustomWindowRule>>>,
    editing_rule_id: &Rc<RefCell<Option<String>>>,
    save_busy: &Rc<std::cell::Cell<bool>>,
    niri_dir: &Path,
    rebuild_slot_weak: &Weak<RefCell<Option<RebuildFn>>>,
    reset_form_fn: &Rc<dyn Fn()>,
    validate_live_weak: &Weak<dyn Fn()>,
    rt_base: &StudioRuntime,
    coord_base: &DomainCoordinator,
    ro: bool,
    is_busy: bool,
    ro_tip: &'static str,
    loc: UiLocale,
) -> gtk4::Box {
    let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
    row.add_css_class("nd-row");
    row.add_css_class("compact");
    row.set_hexpand(true);

    let title_str =
        resolve_rule_display_title(&rule.name, &rule.app_id_regex, MAX_RULE_TITLE_DISPLAY_CHARS);

    let sw = gtk4::Switch::new();
    sw.set_active(rule.enabled);
    sw.set_valign(gtk4::Align::Center);
    let sw_a11y = if loc.is_zh() {
        format!("启用窗口规则 {title_str}")
    } else {
        format!("Enable window rule {title_str}")
    };
    sw.update_property(&[gtk4::accessible::Property::Label(&sw_a11y)]);
    set_pointer(&sw);
    if ro || is_busy {
        sw.set_sensitive(false);
        if ro {
            sw.set_tooltip_text(Some(ro_tip));
        }
    }

    let text_col = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
    text_col.set_hexpand(true);

    let t_lbl = gtk4::Label::new(Some(&title_str));
    t_lbl.add_css_class("nd-row-title");
    t_lbl.add_css_class("nd-user-content");
    t_lbl.set_halign(gtk4::Align::Start);
    configure_ellipsize(&t_lbl, 40);
    text_col.append(&t_lbl);

    let app_pat = sanitize_rule_display_text(&rule.app_id_regex, MAX_RULE_PATTERN_DISPLAY_CHARS);
    let pat_str = match rule
        .title_regex
        .as_deref()
        .map(|t| sanitize_rule_display_text(t, MAX_RULE_PATTERN_DISPLAY_CHARS))
    {
        Some(t_clean) if !t_clean.is_empty() => format!("{app_pat}  |  {t_clean}"),
        _ => app_pat,
    };
    let p_lbl = gtk4::Label::new(Some(&pat_str));
    p_lbl.add_css_class("nd-caption");
    p_lbl.add_css_class("nd-tabular");
    p_lbl.add_css_class("nd-user-content");
    p_lbl.set_halign(gtk4::Align::Start);
    configure_ellipsize(&p_lbl, 56);
    text_col.append(&p_lbl);

    // Feature badges row (wrapping FlowBox so multi-badge rules never clip)
    let badges_row = gtk4::FlowBox::builder()
        .selection_mode(gtk4::SelectionMode::None)
        .homogeneous(false)
        .max_children_per_line(8)
        .column_spacing(6)
        .row_spacing(4)
        .build();
    let add_badge = |txt: &str, extra_cls: Option<&str>, user_content: bool| {
        let b = gtk4::Label::new(Some(txt));
        b.add_css_class("nd-badge");
        if let Some(c) = extra_cls {
            b.add_css_class(c);
        }
        if user_content {
            b.add_css_class("nd-user-content");
        }
        badges_row.insert(&b, -1);
    };
    if rule.open_floating {
        add_badge(tr(loc, "悬浮", "Floating"), Some("nd-badge-accent"), false);
    }
    if rule.open_maximized {
        add_badge(
            tr(loc, "最大化", "Maximized"),
            Some("nd-badge-accent"),
            false,
        );
    }
    if rule.open_fullscreen {
        add_badge(
            tr(loc, "全屏", "Fullscreen"),
            Some("nd-badge-accent"),
            false,
        );
    }
    if rule.block_out_from_screencast {
        add_badge(
            tr(loc, "防录屏隐私", "Screencast Block"),
            Some("nd-badge-ok"),
            false,
        );
    }
    if let Some(op) = rule.opacity {
        let safe_op = clamp_rule_ratio_f32(op, MIN_WINDOW_RULE_OPACITY, MAX_WINDOW_RULE_OPACITY);
        add_badge(&format_opacity_badge(safe_op, loc), None, false);
    }
    if let Some(wp) = rule.default_column_width_proportion {
        let safe_wp = clamp_rule_ratio_f32(
            wp,
            MIN_WINDOW_RULE_COLUMN_PROPORTION,
            MAX_WINDOW_RULE_COLUMN_PROPORTION,
        );
        add_badge(&format_width_badge(safe_wp, loc), None, false);
    }
    if let Some(ref ws) = rule.open_on_workspace {
        let ws_clean = sanitize_rule_display_text(ws, 48);
        if !ws_clean.is_empty() {
            add_badge(&format_workspace_badge(&ws_clean, loc), None, true);
        }
    }
    if badges_row.first_child().is_some() {
        set_flow_children_unfocusable(&badges_row);
        text_col.append(&badges_row);
    }

    row.append(&sw);
    row.append(&text_col);

    let edit_btn = make_pill_button(tr(loc, "编辑", "Edit"), false);
    edit_btn.set_valign(gtk4::Align::Center);
    let edit_a11y = if loc.is_zh() {
        format!("编辑窗口规则 {title_str}")
    } else {
        format!("Edit window rule {title_str}")
    };
    edit_btn.update_property(&[gtk4::accessible::Property::Label(&edit_a11y)]);
    if ro || is_busy {
        edit_btn.set_sensitive(false);
        if ro {
            edit_btn.set_tooltip_text(Some(ro_tip));
        }
    }

    let del_btn = gtk4::Button::with_label(tr(loc, "删除", "Delete"));
    del_btn.add_css_class("nd-action-danger");
    del_btn.set_valign(gtk4::Align::Center);
    let del_a11y = if loc.is_zh() {
        format!("删除窗口规则 {title_str}")
    } else {
        format!("Delete window rule {title_str}")
    };
    del_btn.update_property(&[gtk4::accessible::Property::Label(&del_a11y)]);
    set_pointer(&del_btn);
    if ro || is_busy {
        del_btn.set_sensitive(false);
        if ro {
            del_btn.set_tooltip_text(Some(ro_tip));
        }
    }

    wire_edit_button(&edit_btn, rule, editor, editing_rule_id, ro, loc);
    wire_toggle_switch(
        &sw,
        &rule.id,
        rules_state,
        rt_base,
        coord_base,
        &editor.status_lbl,
        save_busy,
        validate_live_weak,
        rebuild_slot_weak,
        niri_dir,
        loc,
    );
    wire_delete_button(
        &del_btn,
        &rule.id,
        &title_str,
        editing_rule_id,
        reset_form_fn,
        rules_state,
        rt_base,
        coord_base,
        &editor.status_lbl,
        save_busy,
        validate_live_weak,
        rebuild_slot_weak,
        niri_dir,
        loc,
    );

    row.append(&edit_btn);
    row.append(&del_btn);
    row
}
