//! Visual row builders for Row 0 (starter templates), Row 1 (matchers & workspace), and Row 2
//! (behavior & privacy switches) of `window_rules_ui::composer_ui`.
//!
//! Preserves exact widget hierarchy, CSS classes, tooltips, accessible labels/relations,
//! `FlowBox` wrapping bounds, and single-language `zh_CN`/`en_US` copy.

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;

use super::super::super::set_flow_children_unfocusable;
use super::super::templates_helpers::{
    WINDOW_RULE_TEMPLATES, WindowRuleTemplate, make_labeled_switch,
};
use crate::domains::make_pill_button;

pub(super) struct MatcherEntries {
    pub(super) row: gtk4::FlowBox,
    pub(super) name_entry: gtk4::Entry,
    pub(super) app_id_entry: gtk4::Entry,
    pub(super) title_entry: gtk4::Entry,
    pub(super) workspace_entry: gtk4::Entry,
}

pub(super) struct BehaviorSwitches {
    pub(super) row: gtk4::FlowBox,
    pub(super) floating_sw: gtk4::Switch,
    pub(super) maximized_sw: gtk4::Switch,
    pub(super) fullscreen_sw: gtk4::Switch,
    pub(super) privacy_sw: gtk4::Switch,
}

/// Row 0: 4 compact 1-click starter template pills (wrapping `FlowBox` avoids clipping at 880px).
pub(super) fn build_templates_row(
    read_only: bool,
    ro_tip: &'static str,
    loc: UiLocale,
) -> (gtk4::FlowBox, Vec<(WindowRuleTemplate, gtk4::Button)>) {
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
        btn.set_tooltip_text(Some(if read_only { ro_tip } else { tpl.tooltip(loc) }));
        btn.set_sensitive(!read_only);
        templates_row.insert(&btn, -1);
        template_buttons.push((tpl, btn));
    }
    set_flow_children_unfocusable(&templates_row);
    (templates_row, template_buttons)
}

/// Row 1: Matchers & Workspace (wrapping `FlowBox` prevents clipping at 880px in `en_US`).
pub(super) fn build_matchers_row(
    read_only: bool,
    ro_tip: &'static str,
    loc: UiLocale,
) -> MatcherEntries {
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

    for e in [&name_entry, &app_id_entry, &title_entry, &workspace_entry] {
        e.add_css_class("nd-user-content");
        if read_only {
            e.set_sensitive(false);
            e.set_tooltip_text(Some(ro_tip));
        }
    }

    match_row.insert(&name_entry, -1);
    match_row.insert(&app_id_entry, -1);
    match_row.insert(&title_entry, -1);
    match_row.insert(&workspace_entry, -1);
    set_flow_children_unfocusable(&match_row);

    MatcherEntries {
        row: match_row,
        name_entry,
        app_id_entry,
        title_entry,
        workspace_entry,
    }
}

/// Row 2: Behavior & Privacy Switches (wrapping `FlowBox` prevents clipping at 880px).
pub(super) fn build_switches_row(
    read_only: bool,
    ro_tip: &'static str,
    loc: UiLocale,
) -> BehaviorSwitches {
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
        read_only,
        ro_tip,
    );
    let (max_box, maximized_sw) = make_labeled_switch(
        tr(loc, "默认最大化", "Open Maximized"),
        tr(
            loc,
            "新打开窗口自动最大化列宽",
            "Automatically maximize matching windows on open",
        ),
        read_only,
        ro_tip,
    );
    let (full_box, fullscreen_sw) = make_labeled_switch(
        tr(loc, "默认全屏", "Open Fullscreen"),
        tr(
            loc,
            "新打开窗口自动进入全屏独占模式",
            "Automatically open matching windows in fullscreen mode",
        ),
        read_only,
        ro_tip,
    );
    let (priv_box, privacy_sw) = make_labeled_switch(
        tr(loc, "遮蔽截图与录屏", "Hide from capture"),
        tr(
            loc,
            "建议按应用标识匹配。按标题判断时，标题变化可能短暂露出内容。",
            "Prefer the app ID. A title change may briefly expose content when matching by title.",
        ),
        read_only,
        ro_tip,
    );

    switches_row.insert(&float_box, -1);
    switches_row.insert(&max_box, -1);
    switches_row.insert(&full_box, -1);
    switches_row.insert(&priv_box, -1);
    set_flow_children_unfocusable(&switches_row);

    BehaviorSwitches {
        row: switches_row,
        floating_sw,
        maximized_sw,
        fullscreen_sw,
        privacy_sw,
    }
}
