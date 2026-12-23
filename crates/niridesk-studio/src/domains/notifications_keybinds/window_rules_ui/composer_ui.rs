//! Card `"niri-window-rules"` visual composer builder, `RulesComposerUi` bundle,
//! starter template wiring, and top-level `build_window_rules_cards` entry point.

use std::cell::{Cell, RefCell};
use std::path::Path;
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{
    CustomWindowRule, MAX_WINDOW_RULE_COLUMN_PROPORTION, MAX_WINDOW_RULE_OPACITY,
    MIN_WINDOW_RULE_COLUMN_PROPORTION, MIN_WINDOW_RULE_OPACITY, validate_window_rule_regex,
};

use super::super::set_flow_children_unfocusable;
use super::rules_list::wire_rules_list_builder;
use super::save_and_live::{build_live_windows_card, wire_rules_load_and_save};
use super::templates_helpers::{
    WINDOW_RULE_TEMPLATES, WindowRuleTemplate, format_template_applied_status,
    make_labeled_switch, round_rule_ratio,
};
use crate::domains::{
    DomainCoordinator, build_disclosure, build_section_card, make_pill_button,
    set_pointer,
};
use crate::runtime::StudioRuntime;

pub(super) type RebuildFn = Rc<dyn Fn()>;

#[derive(Clone)]
pub(super) struct RulesComposerUi {
    pub(super) card: gtk4::Box,
    pub(super) builder_disc: gtk4::Box,
    pub(super) count_badge: gtk4::Label,
    pub(super) rules_list_box: gtk4::Box,
    pub(super) name_entry: gtk4::Entry,
    pub(super) app_id_entry: gtk4::Entry,
    pub(super) title_entry: gtk4::Entry,
    pub(super) workspace_entry: gtk4::Entry,
    pub(super) floating_sw: gtk4::Switch,
    pub(super) maximized_sw: gtk4::Switch,
    pub(super) fullscreen_sw: gtk4::Switch,
    pub(super) privacy_sw: gtk4::Switch,
    pub(super) opacity_sw: gtk4::Switch,
    pub(super) width_sw: gtk4::Switch,
    pub(super) opacity_scale: gtk4::Scale,
    pub(super) opacity_ro: gtk4::Label,
    pub(super) width_scale: gtk4::Scale,
    pub(super) width_ro: gtk4::Label,
    pub(super) status_lbl: gtk4::Label,
    pub(super) btn_save_rule: gtk4::Button,
    pub(super) btn_cancel_edit: gtk4::Button,
    pub(super) rules_state: Rc<RefCell<Vec<CustomWindowRule>>>,
    pub(super) rules_loading: Rc<Cell<bool>>,
    pub(super) editing_rule_id: Rc<RefCell<Option<String>>>,
    pub(super) save_busy: Rc<Cell<bool>>,
    pub(super) niri_dir: std::path::PathBuf,
    pub(super) rebuild_slot: Rc<RefCell<Option<RebuildFn>>>,
    pub(super) rebuild_slot_weak: std::rc::Weak<RefCell<Option<RebuildFn>>>,
    pub(super) reset_form_fn: Rc<dyn Fn()>,
    pub(super) validate_live: Rc<dyn Fn()>,
    pub(super) ro_tip: &'static str,
}

/// Build Cards `"niri-window-rules"` and `"niri-live-windows"` for Sub-Tab 3 (`"window-rules"`).
pub(in crate::domains::notifications_keybinds) fn build_window_rules_cards(
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    loc: UiLocale,
) -> (gtk4::Box, gtk4::Box) {
    let ro_tip = tr(loc, "只读预览模式", "Read-only preview");
    let (card, hdr, body) = build_section_card(
        tr(loc, "Niri 应用窗口规则可视化构建", "Visual Niri Custom Window Rules"),
        Some(tr(
            loc,
            "按应用标识与标题正则定制悬浮、最大化、全屏、透明度、列宽比例、目标工作区与防录屏隐私屏蔽，写入 custom-window-rules.kdl 前自动校验语法。",
            "Customize per-app floating, maximized, fullscreen, opacity, column width, workspace placement, and screencast privacy block-out in custom-window-rules.kdl with niri validate gating.",
        )),
    );

    let file_badge = gtk4::Label::new(Some("custom-window-rules.kdl"));
    file_badge.add_css_class("nd-badge");
    hdr.append(&file_badge);

    let niri_root_cfg = runtime.niri_root_config.clone();
    let niri_dir = niri_root_cfg
        .parent()
        .unwrap_or_else(|| Path::new("."))
        .to_path_buf();
    // Loaded asynchronously off the GTK main thread.
    let rules_state: Rc<RefCell<Vec<CustomWindowRule>>> = Rc::new(RefCell::new(Vec::new()));
    let rules_loading = Rc::new(Cell::new(true));
    let editing_rule_id: Rc<RefCell<Option<String>>> = Rc::new(RefCell::new(None));
    let save_busy = Rc::new(Cell::new(false));

    let count_badge = gtk4::Label::new(Some(tr(loc, "读取中…", "Loading…")));
    count_badge.add_css_class("nd-badge");
    count_badge.add_css_class("nd-badge-accent");
    count_badge.add_css_class("nd-tabular");
    hdr.append(&count_badge);

    // Expanded by default so templates, matchers, and sliders are immediately actionable without
    // leaving empty space on tabs with only a few custom rules.
    let builder_box = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
    builder_box.add_css_class("nd-inset");
    let builder_disc = build_disclosure(
        tr(
            loc,
            "新建或编辑应用窗口规则（含 4 套常用模板）",
            "Create or Edit Application Window Rule (4 Starter Templates)",
        ),
        None,
        true,
        &builder_box,
    );

    // Row 0: 4 compact 1-click starter template pills (wrapping FlowBox avoids clipping at 880px)
    let templates_row = gtk4::FlowBox::builder()
        .selection_mode(gtk4::SelectionMode::None)
        .homogeneous(false)
        .min_children_per_line(1)
        .max_children_per_line(5)
        .column_spacing(6)
        .row_spacing(6)
        .hexpand(true)
        .build();
    let templates_lbl = gtk4::Label::new(Some(tr(loc, "常用模板", "Templates")));
    templates_lbl.add_css_class("nd-caption");
    templates_lbl.set_valign(gtk4::Align::Center);
    templates_row.insert(&templates_lbl, -1);

    let mut template_buttons: Vec<(WindowRuleTemplate, gtk4::Button)> =
        Vec::with_capacity(WINDOW_RULE_TEMPLATES.len());
    for tpl in WINDOW_RULE_TEMPLATES {
        let btn = make_pill_button(tpl.label(loc), false);
        btn.set_widget_name(&format!("winrule-tpl-{}", tpl.id));
        btn.set_tooltip_text(Some(if runtime.read_only_mode {
            ro_tip
        } else {
            tpl.tooltip(loc)
        }));
        btn.set_sensitive(!runtime.read_only_mode);
        templates_row.insert(&btn, -1);
        template_buttons.push((tpl, btn));
    }
    set_flow_children_unfocusable(&templates_row);
    builder_box.append(&templates_row);

    // Row 1: Matchers & Workspace (wrapping FlowBox prevents clipping at 880px in `en_US`)
    let match_row = gtk4::FlowBox::builder()
        .selection_mode(gtk4::SelectionMode::None)
        .homogeneous(false)
        .min_children_per_line(1)
        .max_children_per_line(2)
        .column_spacing(8)
        .row_spacing(6)
        .hexpand(true)
        .build();

    let name_entry = gtk4::Entry::builder()
        .placeholder_text(tr(loc, "规则名称（可选）", "Rule name (optional)"))
        .hexpand(true)
        .build();
    name_entry.update_property(&[gtk4::accessible::Property::Label(tr(
        loc,
        "窗口规则名称",
        "Window rule name",
    ))]);

    let app_id_entry = gtk4::Entry::builder()
        .placeholder_text(tr(
            loc,
            "应用标识正则（必填，如：^Alacritty$）",
            "App ID regex (required, e.g. ^firefox$)",
        ))
        .hexpand(true)
        .build();
    app_id_entry.update_property(&[gtk4::accessible::Property::Label(tr(
        loc,
        "应用标识正则",
        "Application ID regex",
    ))]);

    let title_entry = gtk4::Entry::builder()
        .placeholder_text(tr(
            loc,
            "窗口标题正则（可选，如：^画中画$）",
            "Title regex (optional, e.g. ^Picture)",
        ))
        .hexpand(true)
        .build();
    title_entry.update_property(&[gtk4::accessible::Property::Label(tr(
        loc,
        "窗口标题正则",
        "Window title regex",
    ))]);

    let workspace_entry = gtk4::Entry::builder()
        .placeholder_text(tr(
            loc,
            "打开工作区（可选，如：2）",
            "Workspace (optional, e.g. work or 2)",
        ))
        .width_chars(18)
        .build();
    workspace_entry.update_property(&[gtk4::accessible::Property::Label(tr(
        loc,
        "目标工作区",
        "Target workspace",
    ))]);

    if runtime.read_only_mode {
        for e in [&name_entry, &app_id_entry, &title_entry, &workspace_entry] {
            e.set_sensitive(false);
            e.set_tooltip_text(Some(ro_tip));
        }
    }

    match_row.insert(&name_entry, -1);
    match_row.insert(&app_id_entry, -1);
    match_row.insert(&title_entry, -1);
    match_row.insert(&workspace_entry, -1);
    set_flow_children_unfocusable(&match_row);
    builder_box.append(&match_row);

    // Row 2: Behavior & Privacy Switches (wrapping FlowBox prevents clipping at 880px)
    let switches_row = gtk4::FlowBox::builder()
        .selection_mode(gtk4::SelectionMode::None)
        .homogeneous(false)
        .min_children_per_line(1)
        .max_children_per_line(4)
        .column_spacing(14)
        .row_spacing(6)
        .hexpand(true)
        .build();

    let (float_box, floating_sw) = make_labeled_switch(
        tr(loc, "默认悬浮", "Open Floating"),
        tr(
            loc,
            "新打开窗口默认以悬浮窗口模式显示",
            "Open matching windows in floating mode by default",
        ),
        runtime.read_only_mode,
        ro_tip,
    );
    let (max_box, maximized_sw) = make_labeled_switch(
        tr(loc, "默认最大化", "Open Maximized"),
        tr(
            loc,
            "新打开窗口自动最大化列宽",
            "Automatically maximize matching windows on open",
        ),
        runtime.read_only_mode,
        ro_tip,
    );
    let (full_box, fullscreen_sw) = make_labeled_switch(
        tr(loc, "默认全屏", "Open Fullscreen"),
        tr(
            loc,
            "新打开窗口自动进入全屏独占模式",
            "Automatically open matching windows in fullscreen mode",
        ),
        runtime.read_only_mode,
        ro_tip,
    );
    let (priv_box, privacy_sw) = make_labeled_switch(
        tr(loc, "防录屏隐私屏蔽", "Block from Screencast"),
        tr(
            loc,
            "在屏幕录制、远程共享与全局截图中自动遮蔽此应用内容",
            "Hide matching windows from screen recordings, screencasts, and screen captures",
        ),
        runtime.read_only_mode,
        ro_tip,
    );

    switches_row.insert(&float_box, -1);
    switches_row.insert(&max_box, -1);
    switches_row.insert(&full_box, -1);
    switches_row.insert(&priv_box, -1);
    set_flow_children_unfocusable(&switches_row);
    builder_box.append(&switches_row);

    // Row 3: Opacity & Column Width Proportion Sliders (0.01 precision preserves exact values like 0.87)
    let sliders_row = gtk4::FlowBox::builder()
        .selection_mode(gtk4::SelectionMode::None)
        .homogeneous(false)
        .min_children_per_line(1)
        .max_children_per_line(2)
        .column_spacing(14)
        .row_spacing(8)
        .hexpand(true)
        .build();

    let opacity_group = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    opacity_group.set_hexpand(true);
    let (op_toggle_box, opacity_sw) = make_labeled_switch(
        tr(loc, "自定义透明度", "Custom Opacity"),
        tr(loc, "启用窗口透明度覆盖", "Override window opacity"),
        runtime.read_only_mode,
        ro_tip,
    );
    let opacity_adj = gtk4::Adjustment::new(0.90, 0.20, 1.00, 0.01, 0.05, 0.0);
    let opacity_scale = gtk4::Scale::new(gtk4::Orientation::Horizontal, Some(&opacity_adj));
    opacity_scale.add_css_class("nd-tactile-slider");
    opacity_scale.set_draw_value(false);
    opacity_scale.set_hexpand(true);
    opacity_scale.set_size_request(120, -1);
    opacity_scale.set_sensitive(false);
    opacity_scale.update_property(&[gtk4::accessible::Property::Label(tr(
        loc,
        "窗口透明度数值",
        "Window opacity value",
    ))]);
    set_pointer(&opacity_scale);
    let opacity_ro = gtk4::Label::new(Some("0.90"));
    opacity_ro.add_css_class("nd-metric-sm");
    opacity_ro.set_width_chars(5);

    {
        let sc = opacity_scale.clone();
        let ro = runtime.read_only_mode;
        opacity_sw.connect_state_set(move |_, active| {
            sc.set_sensitive(!ro && active);
            glib::Propagation::Proceed
        });
    }
    {
        let lbl = opacity_ro.clone();
        opacity_scale.connect_value_changed(move |sc| {
            let v = round_rule_ratio(sc.value(), MIN_WINDOW_RULE_OPACITY, MAX_WINDOW_RULE_OPACITY);
            lbl.set_text(&format!("{v:.2}"));
        });
    }
    opacity_group.append(&op_toggle_box);
    opacity_group.append(&opacity_scale);
    opacity_group.append(&opacity_ro);

    let width_group = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    width_group.set_hexpand(true);
    let (width_toggle_box, width_sw) = make_labeled_switch(
        tr(loc, "默认列宽比例", "Column Width"),
        tr(
            loc,
            "覆盖平铺列默认宽度比例",
            "Override default tiling column width proportion",
        ),
        runtime.read_only_mode,
        ro_tip,
    );
    let width_adj = gtk4::Adjustment::new(0.50, 0.20, 1.00, 0.01, 0.05, 0.0);
    let width_scale = gtk4::Scale::new(gtk4::Orientation::Horizontal, Some(&width_adj));
    width_scale.add_css_class("nd-tactile-slider");
    width_scale.set_draw_value(false);
    width_scale.set_hexpand(true);
    width_scale.set_size_request(120, -1);
    width_scale.set_sensitive(false);
    width_scale.update_property(&[gtk4::accessible::Property::Label(tr(
        loc,
        "默认列宽比例数值",
        "Default column width proportion",
    ))]);
    set_pointer(&width_scale);
    let width_ro = gtk4::Label::new(Some("0.50"));
    width_ro.add_css_class("nd-metric-sm");
    width_ro.set_width_chars(5);

    {
        let sc = width_scale.clone();
        let ro = runtime.read_only_mode;
        width_sw.connect_state_set(move |_, active| {
            sc.set_sensitive(!ro && active);
            glib::Propagation::Proceed
        });
    }
    {
        let lbl = width_ro.clone();
        width_scale.connect_value_changed(move |sc| {
            let v = round_rule_ratio(
                sc.value(),
                MIN_WINDOW_RULE_COLUMN_PROPORTION,
                MAX_WINDOW_RULE_COLUMN_PROPORTION,
            );
            lbl.set_text(&format!("{v:.2}"));
        });
    }
    width_group.append(&width_toggle_box);
    width_group.append(&width_scale);
    width_group.append(&width_ro);

    sliders_row.insert(&opacity_group, -1);
    sliders_row.insert(&width_group, -1);
    set_flow_children_unfocusable(&sliders_row);
    builder_box.append(&sliders_row);

    // Row 4: Status & Submit/Cancel
    let action_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let default_hint = tr(
        loc,
        "修改仅写入独立的 custom-window-rules.kdl，并通过 Niri 语法校验后热重载生效。",
        "Persisted exclusively in isolated custom-window-rules.kdl and hot-reloaded after niri validate passes.",
    );
    let status_lbl = gtk4::Label::new(Some(default_hint));
    status_lbl.add_css_class("nd-caption");
    status_lbl.set_hexpand(true);
    status_lbl.set_halign(gtk4::Align::Start);
    status_lbl.set_xalign(0.0);
    status_lbl.set_wrap(true);

    let btn_cancel_edit = make_pill_button(tr(loc, "取消编辑", "Cancel Edit"), false);
    btn_cancel_edit.set_visible(false);

    let btn_save_rule = make_pill_button(tr(loc, "校验并添加规则", "Validate & Add Rule"), true);
    if runtime.read_only_mode {
        btn_save_rule.set_sensitive(false);
        btn_save_rule.set_tooltip_text(Some(ro_tip));
    }

    action_row.append(&status_lbl);
    action_row.append(&btn_cancel_edit);
    action_row.append(&btn_save_rule);
    builder_box.append(&action_row);

    body.append(&builder_disc);

    // Rules List
    let rules_list_box = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    rules_list_box.set_hexpand(true);
    body.append(&rules_list_box);

    let reset_form_fn: Rc<dyn Fn()> = {
        let edit_id = Rc::clone(&editing_rule_id);
        let ne = name_entry.clone();
        let ae = app_id_entry.clone();
        let te = title_entry.clone();
        let wse = workspace_entry.clone();
        let fl = floating_sw.clone();
        let mx = maximized_sw.clone();
        let fs = fullscreen_sw.clone();
        let pr = privacy_sw.clone();
        let op_sw = opacity_sw.clone();
        let op_sc = opacity_scale.clone();
        let op_r = opacity_ro.clone();
        let wd_sw = width_sw.clone();
        let wd_sc = width_scale.clone();
        let wd_r = width_ro.clone();
        let b_save = btn_save_rule.clone();
        let b_cancel = btn_cancel_edit.clone();

        Rc::new(move || {
            *edit_id.borrow_mut() = None;
            ne.set_text("");
            ae.set_text("");
            te.set_text("");
            wse.set_text("");
            ae.remove_css_class("error");
            te.remove_css_class("error");
            fl.set_active(false);
            mx.set_active(false);
            fs.set_active(false);
            pr.set_active(false);
            op_sw.set_active(false);
            op_sc.set_value(0.90);
            op_sc.set_sensitive(false);
            op_r.set_text("0.90");
            wd_sw.set_active(false);
            wd_sc.set_value(0.50);
            wd_sc.set_sensitive(false);
            wd_r.set_text("0.50");
            b_save.set_label(tr(loc, "校验并添加规则", "Validate & Add Rule"));
            b_cancel.set_visible(false);
        })
    };

    {
        let rst = Rc::clone(&reset_form_fn);
        let st = status_lbl.clone();
        btn_cancel_edit.connect_clicked(move |_| {
            rst();
            st.remove_css_class("error");
            st.set_text(default_hint);
        });
    }

    // Live regex feedback on app_id_entry and title_entry
    let validate_live: Rc<dyn Fn()> = {
        let ae_v = app_id_entry.downgrade();
        let te_v = title_entry.downgrade();
        let st_v = status_lbl.downgrade();
        let btn_v = btn_save_rule.downgrade();
        let ro_v = runtime.read_only_mode;
        let busy_v = Rc::clone(&save_busy);
        let loading_v = Rc::clone(&rules_loading);

        Rc::new(move || {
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
                    "Invalid regex syntax; check brackets, parentheses, or quantifiers.",
                ));
                btn.set_sensitive(false);
            } else {
                st.remove_css_class("error");
                if !busy_v.get() {
                    st.set_text(default_hint);
                }
                btn.set_sensitive(
                    !ro_v && !loading_v.get() && !busy_v.get() && !app_pat.is_empty(),
                );
            }
        })
    };
    validate_live();
    {
        let v = Rc::clone(&validate_live);
        app_id_entry.connect_changed(move |_| v());
    }
    {
        let v = Rc::clone(&validate_live);
        title_entry.connect_changed(move |_| v());
    }

    // Wire 1-click starter templates to pre-fill the composer cleanly (preserving niri validate gating).
    for (tpl, tpl_btn) in template_buttons {
        let edit_id = Rc::clone(&editing_rule_id);
        let ne = name_entry.clone();
        let ae = app_id_entry.clone();
        let te = title_entry.clone();
        let wse = workspace_entry.clone();
        let fl = floating_sw.clone();
        let mx = maximized_sw.clone();
        let fs = fullscreen_sw.clone();
        let pr = privacy_sw.clone();
        let op_sw = opacity_sw.clone();
        let op_sc = opacity_scale.clone();
        let op_r = opacity_ro.clone();
        let wd_sw = width_sw.clone();
        let wd_sc = width_scale.clone();
        let wd_r = width_ro.clone();
        let b_save = btn_save_rule.clone();
        let b_cancel = btn_cancel_edit.clone();
        let st_lbl = status_lbl.clone();
        let val_tpl = Rc::clone(&validate_live);
        let ro = runtime.read_only_mode;
        let busy = Rc::clone(&save_busy);

        tpl_btn.connect_clicked(move |_| {
            if ro || busy.get() {
                return;
            }
            *edit_id.borrow_mut() = None;
            ne.set_text(tpl.label(loc));
            ae.set_text(tpl.app_id_regex);
            te.set_text(tpl.title_regex.unwrap_or(""));
            wse.set_text(tpl.open_on_workspace.unwrap_or(""));
            fl.set_active(tpl.open_floating);
            mx.set_active(tpl.open_maximized);
            fs.set_active(tpl.open_fullscreen);
            pr.set_active(tpl.block_out_from_screencast);

            if let Some(op) = tpl.opacity {
                op_sw.set_active(true);
                op_sc.set_sensitive(!ro);
                op_sc.set_value(f64::from(op));
                op_r.set_text(&format!("{op:.2}"));
            } else {
                op_sw.set_active(false);
                op_sc.set_value(0.90);
                op_sc.set_sensitive(false);
                op_r.set_text("0.90");
            }
            if let Some(wp) = tpl.default_column_width_proportion {
                wd_sw.set_active(true);
                wd_sc.set_sensitive(!ro);
                wd_sc.set_value(f64::from(wp));
                wd_r.set_text(&format!("{wp:.2}"));
            } else {
                wd_sw.set_active(false);
                wd_sc.set_value(0.50);
                wd_sc.set_sensitive(false);
                wd_r.set_text("0.50");
            }

            b_save.set_label(tr(loc, "校验并添加规则", "Validate & Add Rule"));
            b_cancel.set_visible(false);
            val_tpl();
            st_lbl.remove_css_class("error");
            st_lbl.set_text(&format_template_applied_status(tpl, loc));
            let _ = ae.grab_focus();
        });
    }


    let rebuild_slot: Rc<RefCell<Option<RebuildFn>>> = Rc::new(RefCell::new(None));
    let rebuild_slot_weak = Rc::downgrade(&rebuild_slot);

    let ui = RulesComposerUi {
        card, builder_disc, count_badge, rules_list_box, name_entry, app_id_entry, title_entry,
        workspace_entry, floating_sw, maximized_sw, fullscreen_sw, privacy_sw, opacity_sw, width_sw, opacity_scale,
        opacity_ro, width_scale, width_ro, status_lbl, btn_save_rule, btn_cancel_edit,
        rules_state, rules_loading, editing_rule_id, save_busy, niri_dir, rebuild_slot,
        rebuild_slot_weak, reset_form_fn, validate_live, ro_tip,
    };

    wire_rules_list_builder(&ui, runtime, coord, loc);
    wire_rules_load_and_save(&ui, runtime, coord, loc);
    let live_windows_card = build_live_windows_card(&ui, runtime, coord, loc);
    (ui.card, live_windows_card)
}
