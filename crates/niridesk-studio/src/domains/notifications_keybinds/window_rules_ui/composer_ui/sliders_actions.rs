//! Visual builders for Row 3 (opacity/column-width sliders) and Row 4 (status & action bar)
//! of `window_rules_ui::composer_ui`.
//!
//! Preserves exact widget hierarchy, CSS classes, tooltips, accessible labels, `FlowBox` wrapping
//! bounds, and single-language `zh_CN`/`en_US` copy. Slider closures hold only `glib::WeakRef`
//! handles so sibling widgets are never retained past teardown.

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{
    MAX_WINDOW_RULE_COLUMN_PROPORTION, MAX_WINDOW_RULE_OPACITY, MIN_WINDOW_RULE_COLUMN_PROPORTION,
    MIN_WINDOW_RULE_OPACITY,
};

use super::super::super::set_flow_children_unfocusable;
use super::super::templates_helpers::make_labeled_switch;
use super::weak_handles::{DEFAULT_OPACITY_RATIO, DEFAULT_WIDTH_RATIO, sanitize_ratio_for_ui};
use crate::domains::{make_pill_button, set_pointer};

pub(super) struct RatioSliders {
    pub(super) row: gtk4::FlowBox,
    pub(super) opacity_sw: gtk4::Switch,
    pub(super) opacity_scale: gtk4::Scale,
    pub(super) opacity_ro: gtk4::Label,
    pub(super) width_sw: gtk4::Switch,
    pub(super) width_scale: gtk4::Scale,
    pub(super) width_ro: gtk4::Label,
}

pub(super) struct ActionBarWidgets {
    pub(super) row: gtk4::Box,
    pub(super) status_lbl: gtk4::Label,
    pub(super) btn_save_rule: gtk4::Button,
    pub(super) btn_cancel_edit: gtk4::Button,
    pub(super) default_hint: &'static str,
}

/// Row 3: Opacity & Column Width Proportion Sliders (0.01 precision preserves exact values).
pub(super) fn build_sliders_row(
    read_only: bool,
    ro_tip: &'static str,
    loc: UiLocale,
) -> RatioSliders {
    let sliders_row = gtk4::FlowBox::builder()
        .selection_mode(gtk4::SelectionMode::None)
        .homogeneous(false)
        .min_children_per_line(1)
        .max_children_per_line(2)
        .column_spacing(14)
        .row_spacing(8)
        .hexpand(true)
        .build();

    let (opacity_group, opacity_sw, opacity_scale, opacity_ro) = build_ratio_slider_group(
        tr(loc, "自定义透明度", "Custom Opacity"),
        tr(loc, "启用窗口透明度覆盖", "Override window opacity"),
        tr(loc, "窗口透明度数值", "Window opacity value"),
        DEFAULT_OPACITY_RATIO,
        "0.90",
        MIN_WINDOW_RULE_OPACITY,
        MAX_WINDOW_RULE_OPACITY,
        read_only,
        ro_tip,
    );
    let (width_group, width_sw, width_scale, width_ro) = build_ratio_slider_group(
        tr(loc, "默认列宽比例", "Column Width"),
        tr(
            loc,
            "覆盖平铺列默认宽度比例",
            "Override default tiling column width proportion",
        ),
        tr(loc, "默认列宽比例数值", "Default column width proportion"),
        DEFAULT_WIDTH_RATIO,
        "0.50",
        MIN_WINDOW_RULE_COLUMN_PROPORTION,
        MAX_WINDOW_RULE_COLUMN_PROPORTION,
        read_only,
        ro_tip,
    );

    sliders_row.insert(&opacity_group, -1);
    sliders_row.insert(&width_group, -1);
    set_flow_children_unfocusable(&sliders_row);

    RatioSliders {
        row: sliders_row,
        opacity_sw,
        opacity_scale,
        opacity_ro,
        width_sw,
        width_scale,
        width_ro,
    }
}

// 2 internal call sites (`sliders_actions.rs`); takes 9 scalar label/range/read-only params to avoid a one-off spec struct.
#[allow(clippy::too_many_arguments)]
fn build_ratio_slider_group(
    switch_label: &str,
    switch_tooltip: &str,
    scale_a11y_label: &str,
    initial_val: f64,
    initial_text: &str,
    min_val: f32,
    max_val: f32,
    read_only: bool,
    ro_tip: &'static str,
) -> (gtk4::Box, gtk4::Switch, gtk4::Scale, gtk4::Label) {
    let group = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    group.set_hexpand(true);
    let (toggle_box, sw) = make_labeled_switch(switch_label, switch_tooltip, read_only, ro_tip);
    let adj = gtk4::Adjustment::new(initial_val, 0.20, 1.00, 0.01, 0.05, 0.0);
    let scale = gtk4::Scale::new(gtk4::Orientation::Horizontal, Some(&adj));
    scale.add_css_class("nd-tactile-slider");
    scale.set_draw_value(false);
    scale.set_hexpand(true);
    scale.set_size_request(120, -1);
    scale.set_sensitive(false);
    scale.update_property(&[gtk4::accessible::Property::Label(scale_a11y_label)]);
    set_pointer(&scale);
    let ro_lbl = gtk4::Label::new(Some(initial_text));
    ro_lbl.add_css_class("nd-metric-sm");
    ro_lbl.set_width_chars(5);

    // Use WeakRef inside signal closures to avoid retaining sibling widgets past teardown.
    {
        let sc_weak = scale.downgrade();
        sw.connect_state_set(move |_, active| {
            if let Some(sc) = sc_weak.upgrade() {
                sc.set_sensitive(!read_only && active);
            }
            glib::Propagation::Proceed
        });
    }
    {
        let lbl_weak = ro_lbl.downgrade();
        scale.connect_value_changed(move |sc| {
            if let Some(lbl) = lbl_weak.upgrade() {
                let v = sanitize_ratio_for_ui(sc.value(), min_val, max_val);
                lbl.set_text(&format!("{v:.2}"));
            }
        });
    }

    group.append(&toggle_box);
    group.append(&scale);
    group.append(&ro_lbl);
    (group, sw, scale, ro_lbl)
}

/// Row 4: Status label and Submit / Cancel pill buttons.
pub(super) fn build_action_row(
    read_only: bool,
    ro_tip: &'static str,
    loc: UiLocale,
) -> ActionBarWidgets {
    let action_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let default_hint = tr(
        loc,
        "可从下方选取运行中的窗口，自动填写应用标识。",
        "Pick a running window below to fill in the app ID.",
    );
    let status_lbl = gtk4::Label::new(Some(default_hint));
    status_lbl.add_css_class("nd-caption");
    status_lbl.set_hexpand(true);
    status_lbl.set_halign(gtk4::Align::Start);
    status_lbl.set_xalign(0.0);
    status_lbl.set_wrap(true);
    status_lbl.set_wrap_mode(pango::WrapMode::WordChar);
    status_lbl.set_width_chars(1);

    let btn_cancel_edit = make_pill_button(tr(loc, "取消编辑", "Cancel Edit"), false);
    btn_cancel_edit.set_visible(false);

    let btn_save_rule = make_pill_button(tr(loc, "检查新规则", "Review new rule"), true);
    if read_only {
        btn_save_rule.set_sensitive(false);
        btn_save_rule.set_tooltip_text(Some(ro_tip));
    }

    action_row.append(&status_lbl);
    action_row.append(&btn_cancel_edit);
    action_row.append(&btn_save_rule);

    ActionBarWidgets {
        row: action_row,
        status_lbl,
        btn_save_rule,
        btn_cancel_edit,
        default_hint,
    }
}
