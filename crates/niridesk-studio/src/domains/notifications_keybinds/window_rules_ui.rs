//! Domain 9 Sub-Tab 3 (`"window-rules"`) — Visual Niri Custom Window Rules Builder
//! (`"niri-window-rules"`).
//!
//! - **What this file owns**:
//!   Structured visual builder and CRUD list for per-application Niri window rules persisted in
//!   the isolated edge config `niri/conf/custom-window-rules.kdl` (`CustomWindowRule`,
//!   `load_custom_window_rules`, `save_custom_window_rules_validated`):
//!   - Application ID regex (`app_id_regex`) & optional window title regex (`title_regex`)
//!   - Floating, maximized, fullscreen, and screencast privacy block-out (`block-out-from`) toggles
//!   - Window opacity (`0.20..=1.00`) and default column width proportion (`0.20..=1.00`) sliders
//!   - Target workspace placement (`open_on_workspace`)
//!   - 4 curated 1-click starter templates (Game Fullscreen, PiP Floating, Screencast Privacy,
//!     Utility Dialog) that pre-fill the composer without bypassing `niri validate` gating
//!   - Live regex validation, edit/toggle/delete lifecycle, staged `niri validate -c` gate, and
//!     automatic `NiriAction::LoadConfigFile` hot reload.
//! - **Explicitly does NOT touch**: `conf/windows.kdl`, `conf/window-rules-games.kdl`,
//!   `conf/custom-binds.kdl`, or notification rules (`notif_rules.rs`, `keybinds_matrix.rs`).
//! - **Fault-isolation & safety boundaries**: User-entered rule names, regex patterns, and
//!   workspace labels carry `.nd-user-content`; `read_only_mode` disables all write controls.

use std::cell::{Cell, RefCell};
use std::path::Path;
use std::rc::Rc;
use std::time::{SystemTime, UNIX_EPOCH};

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{
    CustomWindowRule, MAX_WINDOW_RULE_COLUMN_PROPORTION, MAX_WINDOW_RULE_OPACITY,
    MIN_WINDOW_RULE_COLUMN_PROPORTION, MIN_WINDOW_RULE_OPACITY, NiriAction, NiriWindow,
    load_custom_window_rules, save_custom_window_rules_validated, validate_custom_window_rule,
    validate_window_rule_regex,
};

use super::set_flow_children_unfocusable;
use crate::domains::{
    DomainCoordinator, build_disclosure, build_empty_state, build_list, build_section_card,
    clear_box_children, configure_ellipsize, confirm_destructive, make_pill_button,
    set_disclosure_expanded, set_pointer,
};
use crate::runtime::StudioRuntime;

/// Curated 1-click starter template that pre-fills the custom window rule composer.
#[derive(Debug, Clone, Copy, PartialEq)]
struct WindowRuleTemplate {
    id: &'static str,
    label_zh: &'static str,
    label_en: &'static str,
    tooltip_zh: &'static str,
    tooltip_en: &'static str,
    app_id_regex: &'static str,
    title_regex: Option<&'static str>,
    open_floating: bool,
    open_maximized: bool,
    open_fullscreen: bool,
    block_out_from_screencast: bool,
    opacity: Option<f32>,
    default_column_width_proportion: Option<f32>,
    open_on_workspace: Option<&'static str>,
}

impl WindowRuleTemplate {
    const fn label(self, loc: UiLocale) -> &'static str {
        if loc.is_zh() {
            self.label_zh
        } else {
            self.label_en
        }
    }

    const fn tooltip(self, loc: UiLocale) -> &'static str {
        if loc.is_zh() {
            self.tooltip_zh
        } else {
            self.tooltip_en
        }
    }

    /// Build a validated candidate [`CustomWindowRule`] from this starter template.
    #[cfg(test)]
    fn to_rule(self, loc: UiLocale) -> CustomWindowRule {
        CustomWindowRule {
            id: format!("tpl-{}", self.id),
            name: self.label(loc).to_string(),
            app_id_regex: self.app_id_regex.to_string(),
            title_regex: self.title_regex.map(str::to_string),
            open_floating: self.open_floating,
            open_maximized: self.open_maximized,
            open_fullscreen: self.open_fullscreen,
            opacity: self.opacity,
            block_out_from_screencast: self.block_out_from_screencast,
            default_column_width_proportion: self.default_column_width_proportion,
            open_on_workspace: self.open_on_workspace.map(str::to_string),
            enabled: true,
        }
    }
}

/// 4 validated 1-click starter templates covering common desktop, gaming, and privacy rules.
const WINDOW_RULE_TEMPLATES: [WindowRuleTemplate; 4] = [
    WindowRuleTemplate {
        id: "game-fullscreen",
        label_zh: "游戏全屏直通",
        label_en: "Game Fullscreen",
        tooltip_zh: "匹配常见游戏启动器窗口并默认进入全屏直通，便于可变刷新率生效。",
        tooltip_en: "Match Steam and Gamescope windows and open fullscreen for direct VRR pass-through.",
        app_id_regex: r"^(steam_app_|gamescope)",
        title_regex: None,
        open_floating: false,
        open_maximized: false,
        open_fullscreen: true,
        block_out_from_screencast: false,
        opacity: None,
        default_column_width_proportion: None,
        open_on_workspace: None,
    },
    WindowRuleTemplate {
        id: "pip-floating",
        label_zh: "画中画悬浮",
        label_en: "PiP Floating",
        tooltip_zh: "匹配各浏览器与播放器中的画中画窗口并默认以悬浮模式打开。",
        tooltip_en: "Match Picture-in-Picture windows across browsers and players and open floating.",
        // `validate_window_rule_regex` requires a non-empty `app_id_regex`, so `.*` matches PiP
        // regardless of browser/player app-id.
        app_id_regex: ".*",
        title_regex: Some(r"^(Picture-in-Picture|画中画)$"),
        open_floating: true,
        open_maximized: false,
        open_fullscreen: false,
        block_out_from_screencast: false,
        opacity: None,
        default_column_width_proportion: None,
        open_on_workspace: None,
    },
    WindowRuleTemplate {
        id: "screencast-privacy",
        label_zh: "录屏隐私遮蔽",
        label_en: "Screencast Privacy",
        tooltip_zh: "匹配密码管理器窗口并在录屏、投屏与全局截图中自动遮蔽内容。",
        tooltip_en: "Match KeePassXC and Bitwarden windows and block them from screencasts and captures.",
        app_id_regex: r"^(org\.keepassxc\.KeePassXC|Bitwarden)$",
        title_regex: None,
        open_floating: false,
        open_maximized: false,
        open_fullscreen: false,
        block_out_from_screencast: true,
        opacity: None,
        default_column_width_proportion: None,
        open_on_workspace: None,
    },
    WindowRuleTemplate {
        id: "utility-dialog",
        label_zh: "工具窗口浮动",
        label_en: "Utility Dialog",
        tooltip_zh: "匹配音频、网络与蓝牙控制面板并默认以悬浮窗口打开。",
        tooltip_en: "Match audio, network, and Bluetooth utility dialogs and open them floating.",
        app_id_regex: r"^(pavucontrol|nm-connection-editor|blueman-manager)$",
        title_regex: None,
        open_floating: true,
        open_maximized: false,
        open_fullscreen: false,
        block_out_from_screencast: false,
        opacity: None,
        default_column_width_proportion: None,
        open_on_workspace: None,
    },
];

fn format_template_applied_status(tpl: WindowRuleTemplate, loc: UiLocale) -> String {
    if loc.is_zh() {
        format!("已预填“{}”模板，可微调后点击校验并添加规则。", tpl.label(loc))
    } else {
        format!(
            "Pre-filled \"{}\" template; tweak if needed, then click Validate & Add Rule.",
            tpl.label(loc)
        )
    }
}

fn format_workspace_badge(ws: &str, loc: UiLocale) -> String {
    if loc.is_zh() {
        format!("指定工作区：{ws}")
    } else {
        format!("Workspace: {ws}")
    }
}

/// Resolve the display name for a saved window rule without falling back to `len() + 1`
/// when editing an existing rule.
fn resolve_window_rule_name(
    raw_name: &str,
    existing_name: Option<&str>,
    app_pat: &str,
    next_idx: usize,
    loc: UiLocale,
) -> String {
    let trimmed = raw_name.trim();
    if !trimmed.is_empty() {
        return trimmed.to_string();
    }
    if let Some(prev) = existing_name {
        let prev_trimmed = prev.trim();
        if !prev_trimmed.is_empty() {
            return prev_trimmed.to_string();
        }
        return app_pat.to_string();
    }
    if loc.is_zh() {
        format!("窗口规则 #{next_idx:02}")
    } else {
        format!("Window Rule #{next_idx:02}")
    }
}

fn round_rule_ratio(raw: f64, min: f32, max: f32) -> f32 {
    ((raw * 100.0).round() / 100.0).clamp(f64::from(min), f64::from(max)) as f32
}

fn format_rules_badge(rules: &[CustomWindowRule], loc: UiLocale) -> String {
    let enabled_count = rules.iter().filter(|r| r.enabled).count();
    if loc.is_zh() {
        format!("{enabled_count} / {} 条已启用", rules.len())
    } else {
        format!("{enabled_count} / {} Active", rules.len())
    }
}

fn format_opacity_badge(opacity: f32, loc: UiLocale) -> String {
    let pct = (opacity.clamp(MIN_WINDOW_RULE_OPACITY, MAX_WINDOW_RULE_OPACITY) * 100.0).round() as u32;
    if loc.is_zh() {
        format!("透明度 {pct}%")
    } else {
        format!("Opacity {pct}%")
    }
}

fn format_width_badge(prop: f32, loc: UiLocale) -> String {
    let pct = (prop.clamp(
        MIN_WINDOW_RULE_COLUMN_PROPORTION,
        MAX_WINDOW_RULE_COLUMN_PROPORTION,
    ) * 100.0)
        .round() as u32;
    if loc.is_zh() {
        format!("列宽 {pct}%")
    } else {
        format!("Width {pct}%")
    }
}

fn make_labeled_switch(
    label_txt: &str,
    tooltip: &str,
    read_only: bool,
    ro_tip: &str,
) -> (gtk4::Box, gtk4::Switch) {
    let box_w = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    let lbl = gtk4::Label::new(Some(label_txt));
    lbl.add_css_class("nd-caption");
    let sw = gtk4::Switch::builder()
        .active(false)
        .valign(gtk4::Align::Center)
        .build();
    sw.update_relation(&[gtk4::accessible::Relation::LabelledBy(&[lbl.upcast_ref()])]);
    sw.set_tooltip_text(Some(if read_only { ro_tip } else { tooltip }));
    sw.set_sensitive(!read_only);
    set_pointer(&sw);
    box_w.append(&lbl);
    box_w.append(&sw);
    (box_w, sw)
}

/// Escape regex metacharacters in a live window `app_id` and wrap with `^...$` for exact matching.
pub(super) fn escape_exact_regex_anchor(raw: &str) -> String {
    let mut escaped = String::with_capacity(raw.len() + 4);
    escaped.push('^');
    for ch in raw.trim().chars() {
        if matches!(
            ch,
            '\\' | '.' | '+' | '*' | '?' | '(' | ')' | '|' | '[' | ']' | '{' | '}' | '^' | '$'
        ) {
            escaped.push('\\');
        }
        escaped.push(ch);
    }
    escaped.push('$');
    escaped
}

fn format_live_windows_badge(count: usize, loc: UiLocale) -> String {
    if loc.is_zh() {
        format!("{count} 个运行窗口")
    } else {
        format!("{count} Open")
    }
}

fn format_picked_window_status(app_id: &str, loc: UiLocale) -> String {
    if loc.is_zh() {
        format!("已自动填入运行中窗口“{app_id}”的精确匹配正则，勾选所需行为后点击校验并添加即可。")
    } else {
        format!("Filled exact regex for running window \"{app_id}\"; pick behavior flags and click Validate & Add Rule.")
    }
}

/// Build Cards `"niri-window-rules"` and `"niri-live-windows"` for Sub-Tab 3 (`"window-rules"`).
pub(super) fn build_window_rules_cards(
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

    type RebuildFn = Rc<dyn Fn()>;
    let rebuild_slot: Rc<RefCell<Option<RebuildFn>>> = Rc::new(RefCell::new(None));
    let rebuild_slot_weak = Rc::downgrade(&rebuild_slot);

    let rebuild_rules_fn: RebuildFn = {
        let list_weak = rules_list_box.downgrade();
        let state_ref = Rc::clone(&rules_state);
        let loading_ref = Rc::clone(&rules_loading);
        let badge_weak = count_badge.downgrade();
        let rt_base = runtime.clone();
        let coord_base = coord.clone();
        let status_weak = status_lbl.downgrade();
        let busy_base = Rc::clone(&save_busy);
        let save_btn_weak = btn_save_rule.downgrade();
        let slot_weak = rebuild_slot_weak.clone();
        let dir_base = niri_dir.clone();

        let edit_id_ref = Rc::clone(&editing_rule_id);
        let ne_edit = name_entry.downgrade();
        let ae_edit = app_id_entry.downgrade();
        let te_edit = title_entry.downgrade();
        let wse_edit = workspace_entry.downgrade();
        let fl_edit = floating_sw.downgrade();
        let mx_edit = maximized_sw.downgrade();
        let fs_edit = fullscreen_sw.downgrade();
        let pr_edit = privacy_sw.downgrade();
        let op_sw_edit = opacity_sw.downgrade();
        let op_sc_edit = opacity_scale.downgrade();
        let op_ro_edit = opacity_ro.downgrade();
        let wd_sw_edit = width_sw.downgrade();
        let wd_sc_edit = width_scale.downgrade();
        let wd_ro_edit = width_ro.downgrade();
        let b_cancel_edit = btn_cancel_edit.downgrade();
        let builder_disc_edit = builder_disc.clone();
        let rst_edit = Rc::clone(&reset_form_fn);
        let val_edit = Rc::downgrade(&validate_live);

        Rc::new(move || {
            let Some(list_w) = list_weak.upgrade() else {
                return;
            };
            clear_box_children(&list_w);
            if loading_ref.get() {
                if let Some(bw) = badge_weak.upgrade() {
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
            let snapshot = state_ref.borrow().clone();
            if let Some(bw) = badge_weak.upgrade() {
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
            let is_busy = busy_base.get();
            let rules_list = build_list();

            for rule in snapshot {
                let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
                row.add_css_class("nd-row");
                row.add_css_class("compact");
                row.set_hexpand(true);

                let title_str = if rule.name.trim().is_empty() {
                    rule.app_id_regex.clone()
                } else {
                    rule.name.trim().to_string()
                };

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

                let pat_str = match rule.title_regex.as_deref().map(str::trim) {
                    Some(t) if !t.is_empty() => format!("{}  |  {t}", rule.app_id_regex),
                    _ => rule.app_id_regex.clone(),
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
                    add_badge(tr(loc, "最大化", "Maximized"), Some("nd-badge-accent"), false);
                }
                if rule.open_fullscreen {
                    add_badge(tr(loc, "全屏", "Fullscreen"), Some("nd-badge-accent"), false);
                }
                if rule.block_out_from_screencast {
                    add_badge(
                        tr(loc, "防录屏隐私", "Screencast Block"),
                        Some("nd-badge-ok"),
                        false,
                    );
                }
                if let Some(op) = rule.opacity {
                    add_badge(&format_opacity_badge(op, loc), None, false);
                }
                if let Some(wp) = rule.default_column_width_proportion {
                    add_badge(&format_width_badge(wp, loc), None, false);
                }
                if let Some(ref ws) = rule.open_on_workspace
                    && !ws.trim().is_empty()
                {
                    add_badge(&format_workspace_badge(ws.trim(), loc), None, true);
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

                // Edit handler
                {
                    let rule_c = rule.clone();
                    let eid = Rc::clone(&edit_id_ref);
                    let ne = ne_edit.clone();
                    let ae = ae_edit.clone();
                    let te = te_edit.clone();
                    let wse = wse_edit.clone();
                    let fl = fl_edit.clone();
                    let mx = mx_edit.clone();
                    let fs_w = fs_edit.clone();
                    let pr = pr_edit.clone();
                    let op_s = op_sw_edit.clone();
                    let op_sc = op_sc_edit.clone();
                    let op_r = op_ro_edit.clone();
                    let wd_s = wd_sw_edit.clone();
                    let wd_sc = wd_sc_edit.clone();
                    let wd_r = wd_ro_edit.clone();
                    let b_save = save_btn_weak.clone();
                    let b_cancel = b_cancel_edit.clone();
                    let st_lbl = status_weak.clone();
                    let disc_w = builder_disc_edit.downgrade();
                    let ro_e = ro;

                    edit_btn.connect_clicked(move |_| {
                        if ro_e {
                            return;
                        }
                        if let Some(d) = disc_w.upgrade() {
                            set_disclosure_expanded(&d, true);
                        }
                        *eid.borrow_mut() = Some(rule_c.id.clone());
                        if let Some(w) = ne.upgrade() {
                            w.set_text(&rule_c.name);
                        }
                        if let Some(w) = ae.upgrade() {
                            w.set_text(&rule_c.app_id_regex);
                            let _ = w.grab_focus();
                        }
                        if let Some(w) = te.upgrade() {
                            w.set_text(rule_c.title_regex.as_deref().unwrap_or(""));
                        }
                        if let Some(w) = wse.upgrade() {
                            w.set_text(rule_c.open_on_workspace.as_deref().unwrap_or(""));
                        }
                        if let Some(w) = fl.upgrade() {
                            w.set_active(rule_c.open_floating);
                        }
                        if let Some(w) = mx.upgrade() {
                            w.set_active(rule_c.open_maximized);
                        }
                        if let Some(w) = fs_w.upgrade() {
                            w.set_active(rule_c.open_fullscreen);
                        }
                        if let Some(w) = pr.upgrade() {
                            w.set_active(rule_c.block_out_from_screencast);
                        }

                        if let Some(op) = rule_c.opacity {
                            if let Some(w) = op_s.upgrade() {
                                w.set_active(true);
                            }
                            if let Some(w) = op_sc.upgrade() {
                                w.set_sensitive(true);
                                w.set_value(f64::from(op));
                            }
                            if let Some(w) = op_r.upgrade() {
                                w.set_text(&format!("{op:.2}"));
                            }
                        } else {
                            if let Some(w) = op_s.upgrade() {
                                w.set_active(false);
                            }
                            if let Some(w) = op_sc.upgrade() {
                                w.set_sensitive(false);
                            }
                        }
                        if let Some(wp) = rule_c.default_column_width_proportion {
                            if let Some(w) = wd_s.upgrade() {
                                w.set_active(true);
                            }
                            if let Some(w) = wd_sc.upgrade() {
                                w.set_sensitive(true);
                                w.set_value(f64::from(wp));
                            }
                            if let Some(w) = wd_r.upgrade() {
                                w.set_text(&format!("{wp:.2}"));
                            }
                        } else {
                            if let Some(w) = wd_s.upgrade() {
                                w.set_active(false);
                            }
                            if let Some(w) = wd_sc.upgrade() {
                                w.set_sensitive(false);
                            }
                        }

                        if let Some(w) = b_save.upgrade() {
                            w.set_label(tr(loc, "校验并保存修改", "Validate & Save Changes"));
                            w.set_sensitive(true);
                        }
                        if let Some(w) = b_cancel.upgrade() {
                            w.set_visible(true);
                        }
                        if let Some(w) = st_lbl.upgrade() {
                            w.remove_css_class("error");
                            w.set_text(tr(
                                loc,
                                "正在编辑已选窗口规则，完成后点击校验并保存修改。",
                                "Editing selected window rule; click Validate & Save Changes when ready.",
                            ));
                        }
                    });
                }

                // Toggle enabled handler (never destroy Switch inside its own `state-set` handler)
                {
                    let rule_id = rule.id.clone();
                    let st_tg = Rc::clone(&state_ref);
                    let rt_tg = rt_base.clone();
                    let coord_tg = coord_base.clone();
                    let status_tg = status_weak.clone();
                    let busy_tg = Rc::clone(&busy_base);
                    let val_tg = val_edit.clone();
                    let slot_tg = slot_weak.clone();
                    let dir_tg = dir_base.clone();

                    sw.connect_state_set(move |sw_ref, enabled| {
                        if rt_tg.read_only_mode || busy_tg.get() {
                            return glib::Propagation::Stop;
                        }
                        let mut next_rules = st_tg.borrow().clone();
                        if let Some(target) = next_rules.iter_mut().find(|r| r.id == rule_id) {
                            target.enabled = enabled;
                        }
                        busy_tg.set(true);
                        sw_ref.set_sensitive(false);
                        if let Some(v) = val_tg.upgrade() {
                            v();
                        }

                        let next_bg = next_rules.clone();
                        let dir_bg = dir_tg.clone();
                        let niri_client = rt_tg.niri.clone();
                        let st_done = Rc::clone(&st_tg);
                        let busy_done = Rc::clone(&busy_tg);
                        let val_done = val_tg.clone();
                        let status_done = status_tg.clone();
                        let coord_done = coord_tg.clone();
                        let slot_done = slot_tg.clone();

                        coord_tg.spawn_scoped(
                            &rt_tg,
                            async move {
                                save_custom_window_rules_validated(&dir_bg, &next_bg)
                                    .await
                                    .map_err(|e| e.to_string())?;
                                let reload_err = if let Some(client) = niri_client {
                                    client
                                        .action(NiriAction::LoadConfigFile { path: None })
                                        .await
                                        .err()
                                        .map(|e| e.to_string())
                                } else {
                                    None
                                };
                                Ok::<(Vec<CustomWindowRule>, Option<String>), String>((
                                    next_bg, reload_err,
                                ))
                            },
                            move |res| {
                                busy_done.set(false);
                                if let Some(v) = val_done.upgrade() {
                                    v();
                                }
                                match res {
                                    Ok((saved, reload_err)) => {
                                        *st_done.borrow_mut() = saved;
                                        if let Some(re) = reload_err {
                                            let base = tr(
                                                loc,
                                                "窗口规则已保存，但 Niri 热重载失败",
                                                "Window rule saved, but Niri reload failed",
                                            );
                                            let msg = format!("{base} ({re})");
                                            if let Some(sl) = status_done.upgrade() {
                                                sl.add_css_class("error");
                                                sl.set_text(&msg);
                                            }
                                            coord_done.toast(&msg);
                                        } else {
                                            let msg = if enabled {
                                                tr(
                                                    loc,
                                                    "已启用应用窗口规则并刷新 Niri 配置。",
                                                    "Enabled window rule and reloaded Niri config.",
                                                )
                                            } else {
                                                tr(
                                                    loc,
                                                    "已停用应用窗口规则并刷新 Niri 配置。",
                                                    "Disabled window rule and reloaded Niri config.",
                                                )
                                            };
                                            if let Some(sl) = status_done.upgrade() {
                                                sl.remove_css_class("error");
                                                sl.set_text(msg);
                                            }
                                            coord_done.toast(msg);
                                        }
                                    }
                                    Err(err) => {
                                        let base = tr(
                                            loc,
                                            "更新窗口规则失败，已保留原有 custom-window-rules.kdl。",
                                            "Failed updating window rule; custom-window-rules.kdl unchanged.",
                                        );
                                        let msg = format!("{base} ({err})");
                                        if let Some(sl) = status_done.upgrade() {
                                            sl.add_css_class("error");
                                            sl.set_text(&msg);
                                        }
                                        coord_done.toast(&msg);
                                    }
                                }
                                if let Some(slot) = slot_done.upgrade()
                                    && let Some(ref cb) = *slot.borrow()
                                {
                                    cb();
                                }
                            },
                        );
                        glib::Propagation::Proceed
                    });
                }

                // Delete handler (confirm before removing)
                {
                    let rule_id = rule.id.clone();
                    let rule_title_del = title_str.clone();
                    let eid_del = Rc::clone(&edit_id_ref);
                    let rst_del = Rc::clone(&rst_edit);
                    let st_del = Rc::clone(&state_ref);
                    let rt_del = rt_base.clone();
                    let coord_del = coord_base.clone();
                    let status_del = status_weak.clone();
                    let busy_del = Rc::clone(&busy_base);
                    let val_del = val_edit.clone();
                    let slot_del = slot_weak.clone();
                    let dir_del = dir_base.clone();

                    del_btn.connect_clicked(move |btn| {
                        if rt_del.read_only_mode || busy_del.get() {
                            return;
                        }
                        let heading = tr(loc, "确认删除该窗口规则？", "Delete window rule?");
                        let body = if loc.is_zh() {
                            format!(
                                "即将从 custom-window-rules.kdl 删除“{rule_title_del}”并校验热重载 Niri 配置。"
                            )
                        } else {
                            format!(
                                "Remove \"{rule_title_del}\" from custom-window-rules.kdl and validate/reload Niri config?"
                            )
                        };
                        let accept = tr(loc, "删除规则", "Delete Rule");

                        let rule_id_ok = rule_id.clone();
                        let eid_ok = Rc::clone(&eid_del);
                        let rst_ok = Rc::clone(&rst_del);
                        let st_ok = Rc::clone(&st_del);
                        let rt_ok = rt_del.clone();
                        let coord_ok = coord_del.clone();
                        let status_ok = status_del.clone();
                        let busy_ok = Rc::clone(&busy_del);
                        let val_ok = val_del.clone();
                        let slot_ok = slot_del.clone();
                        let dir_ok = dir_del.clone();

                        confirm_destructive(Some(btn), heading, &body, accept, move || {
                            if rt_ok.read_only_mode || busy_ok.get() {
                                return;
                            }
                            let mut next_rules = st_ok.borrow().clone();
                            next_rules.retain(|r| r.id != rule_id_ok);

                            busy_ok.set(true);
                            if let Some(v) = val_ok.upgrade() {
                                v();
                            }
                            if let Some(slot) = slot_ok.upgrade()
                                && let Some(ref cb) = *slot.borrow()
                            {
                                cb();
                            }
                            if let Some(sl) = status_ok.upgrade() {
                                sl.remove_css_class("error");
                                sl.set_text(tr(
                                    loc,
                                    "正在校验并更新 custom-window-rules.kdl…",
                                    "Validating and updating custom-window-rules.kdl…",
                                ));
                            }

                            let next_bg = next_rules.clone();
                            let dir_bg = dir_ok.clone();
                            let niri_client = rt_ok.niri.clone();
                            let st_done = Rc::clone(&st_ok);
                            let busy_done = Rc::clone(&busy_ok);
                            let val_done = val_ok.clone();
                            let status_done = status_ok.clone();
                            let coord_done = coord_ok.clone();
                            let slot_done = slot_ok.clone();
                            let eid_done = eid_ok;
                            let rst_done = rst_ok;
                            let deleted_id = rule_id_ok;

                            coord_ok.spawn_scoped(
                                &rt_ok,
                                async move {
                                    save_custom_window_rules_validated(&dir_bg, &next_bg)
                                        .await
                                        .map_err(|e| e.to_string())?;
                                    let reload_err = if let Some(client) = niri_client {
                                        client
                                            .action(NiriAction::LoadConfigFile { path: None })
                                            .await
                                            .err()
                                            .map(|e| e.to_string())
                                    } else {
                                        None
                                    };
                                    Ok::<(Vec<CustomWindowRule>, Option<String>), String>((
                                        next_bg, reload_err,
                                    ))
                                },
                                move |res| {
                                    busy_done.set(false);
                                    if let Some(v) = val_done.upgrade() {
                                        v();
                                    }
                                    match res {
                                        Ok((saved, reload_err)) => {
                                            *st_done.borrow_mut() = saved;
                                            if eid_done.borrow().as_deref()
                                                == Some(deleted_id.as_str())
                                            {
                                                rst_done();
                                            }
                                            if let Some(re) = reload_err {
                                                let base = tr(
                                                    loc,
                                                    "已删除窗口规则，但 Niri 热重载失败",
                                                    "Deleted window rule, but Niri reload failed",
                                                );
                                                let msg = format!("{base} ({re})");
                                                if let Some(sl) = status_done.upgrade() {
                                                    sl.add_css_class("error");
                                                    sl.set_text(&msg);
                                                }
                                                coord_done.toast(&msg);
                                            } else {
                                                let msg = tr(
                                                    loc,
                                                    "已删除窗口规则并热重载 Niri 配置。",
                                                    "Deleted window rule and reloaded Niri config.",
                                                );
                                                if let Some(sl) = status_done.upgrade() {
                                                    sl.remove_css_class("error");
                                                    sl.set_text(msg);
                                                }
                                                coord_done.toast(msg);
                                            }
                                        }
                                        Err(err) => {
                                            let base = tr(
                                                loc,
                                                "删除窗口规则失败，已保留原有 custom-window-rules.kdl。",
                                                "Failed removing window rule; custom-window-rules.kdl unchanged.",
                                            );
                                            let msg = format!("{base} ({err})");
                                            if let Some(sl) = status_done.upgrade() {
                                                sl.add_css_class("error");
                                                sl.set_text(&msg);
                                            }
                                            coord_done.toast(&msg);
                                        }
                                    }
                                    if let Some(slot) = slot_done.upgrade()
                                        && let Some(ref cb) = *slot.borrow()
                                    {
                                        cb();
                                    }
                                },
                            );
                        });
                    });
                }

                row.append(&edit_btn);
                row.append(&del_btn);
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

    // Load custom window rules asynchronously off the GTK main thread.
    {
        let dir_init = niri_dir.clone();
        let st_init = Rc::clone(&rules_state);
        let loading_init = Rc::clone(&rules_loading);
        let slot_init = rebuild_slot_weak.clone();
        let val_init = Rc::clone(&validate_live);
        coord.spawn_scoped(
            runtime,
            async move {
                tokio::task::spawn_blocking(move || load_custom_window_rules(&dir_init))
                    .await
                    .unwrap_or_default()
            },
            move |loaded| {
                loading_init.set(false);
                *st_init.borrow_mut() = loaded;
                val_init();
                if let Some(slot) = slot_init.upgrade()
                    && let Some(ref cb) = *slot.borrow()
                {
                    cb();
                }
            },
        );
    }

    for entry in [&name_entry, &app_id_entry, &title_entry, &workspace_entry] {
        let b = btn_save_rule.clone();
        entry.connect_activate(move |_| {
            if b.is_sensitive() {
                b.emit_clicked();
            }
        });
    }

    let ne_pick = name_entry.clone();
    let ae_pick = app_id_entry.clone();
    let te_pick = title_entry.clone();
    let wse_pick = workspace_entry.clone();
    let b_save_pick = btn_save_rule.clone();
    let b_cancel_pick = btn_cancel_edit.clone();
    let st_pick = status_lbl.clone();
    let disc_pick = builder_disc.clone();
    let edit_id_pick = Rc::clone(&editing_rule_id);
    let busy_pick = Rc::clone(&save_busy);
    let val_pick = Rc::clone(&validate_live);

    // Add / Save Rule handler
    {
        let rt_s = runtime.clone();
        let coord_s = coord.clone();
        let state_s = Rc::clone(&rules_state);
        let loading_s = Rc::clone(&rules_loading);
        let edit_id_s = Rc::clone(&editing_rule_id);
        let busy_s = Rc::clone(&save_busy);
        let ne = name_entry;
        let ae = app_id_entry;
        let te = title_entry;
        let wse = workspace_entry;
        let fl = floating_sw;
        let mx = maximized_sw;
        let fs_w = fullscreen_sw;
        let pr = privacy_sw;
        let op_sw = opacity_sw;
        let op_sc = opacity_scale;
        let wd_sw = width_sw;
        let wd_sc = width_scale;
        let st_lbl = status_lbl;
        let btn_s = btn_save_rule;
        let rst_s = Rc::clone(&reset_form_fn);
        let rows_s = rebuild_slot_weak;
        let val_s = validate_live;
        let dir_s = niri_dir;

        btn_s.clone().connect_clicked(move |_| {
            if rt_s.read_only_mode || loading_s.get() || busy_s.get() {
                return;
            }
            ae.remove_css_class("error");
            te.remove_css_class("error");

            let app_pat = ae.text().trim().to_string();
            if app_pat.is_empty() || validate_window_rule_regex(&app_pat).is_err() {
                ae.add_css_class("error");
                st_lbl.add_css_class("error");
                let msg = tr(
                    loc,
                    "请填写有效的应用标识正则表达式。",
                    "Please enter a valid application ID regex.",
                );
                st_lbl.set_text(msg);
                coord_s.toast(msg);
                return;
            }
            let title_pat_raw = te.text().trim().to_string();
            if !title_pat_raw.is_empty() && validate_window_rule_regex(&title_pat_raw).is_err() {
                te.add_css_class("error");
                st_lbl.add_css_class("error");
                let msg = tr(
                    loc,
                    "窗口标题正则表达式语法无效。",
                    "Window title regular expression is invalid.",
                );
                st_lbl.set_text(msg);
                coord_s.toast(msg);
                return;
            }

            let editing_existing_id = edit_id_s.borrow().clone();
            let ts = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_or(0, |d| d.as_millis());
            let id = editing_existing_id
                .clone()
                .unwrap_or_else(|| format!("winrule-{ts}"));
            let (existing_enabled, existing_name) = {
                let guard = state_s.borrow();
                editing_existing_id
                    .as_deref()
                    .and_then(|eid| guard.iter().find(|r| r.id == eid))
                    .map_or((true, None), |r| (r.enabled, Some(r.name.clone())))
            };

            let raw_name = ne.text();
            let next_idx = state_s.borrow().len() + 1;
            let rule_name = resolve_window_rule_name(
                &raw_name,
                existing_name.as_deref(),
                &app_pat,
                next_idx,
                loc,
            );

            let opacity = op_sw.is_active().then(|| {
                round_rule_ratio(
                    op_sc.value(),
                    MIN_WINDOW_RULE_OPACITY,
                    MAX_WINDOW_RULE_OPACITY,
                )
            });
            let width_prop = wd_sw.is_active().then(|| {
                round_rule_ratio(
                    wd_sc.value(),
                    MIN_WINDOW_RULE_COLUMN_PROPORTION,
                    MAX_WINDOW_RULE_COLUMN_PROPORTION,
                )
            });
            let ws_raw = wse.text().trim().to_string();

            let candidate = CustomWindowRule {
                id: id.clone(),
                name: rule_name,
                app_id_regex: app_pat,
                title_regex: (!title_pat_raw.is_empty()).then_some(title_pat_raw),
                open_floating: fl.is_active(),
                open_maximized: mx.is_active(),
                open_fullscreen: fs_w.is_active(),
                opacity,
                block_out_from_screencast: pr.is_active(),
                default_column_width_proportion: width_prop,
                open_on_workspace: (!ws_raw.is_empty()).then_some(ws_raw),
                enabled: existing_enabled,
            };

            let validated = match validate_custom_window_rule(&candidate) {
                Ok(v) => v,
                Err(_) => {
                    st_lbl.add_css_class("error");
                    let msg = tr(
                        loc,
                        "窗口规则参数校验失败，请检查工作区名称或输入是否包含非法换行。",
                        "Window rule validation failed; check workspace name or remove control characters.",
                    );
                    st_lbl.set_text(msg);
                    coord_s.toast(msg);
                    return;
                }
            };

            let mut next_rules = state_s.borrow().clone();
            if let Some(existing) = next_rules.iter_mut().find(|r| r.id == validated.id) {
                *existing = validated;
            } else {
                next_rules.push(validated);
            }

            busy_s.set(true);
            val_s();
            if let Some(slot) = rows_s.upgrade()
                && let Some(ref cb) = *slot.borrow()
            {
                cb();
            }
            st_lbl.remove_css_class("error");
            st_lbl.set_text(tr(
                loc,
                "正在执行 Niri 配置语法校验并写入 custom-window-rules.kdl…",
                "Validating Niri configuration and writing custom-window-rules.kdl…",
            ));

            let next_bg = next_rules;
            let dir_bg = dir_s.clone();
            let niri_client = rt_s.niri.clone();
            let state_done = Rc::clone(&state_s);
            let busy_done = Rc::clone(&busy_s);
            let val_done = Rc::clone(&val_s);
            let st_done = st_lbl.clone();
            let coord_done = coord_s.clone();
            let rst_done = Rc::clone(&rst_s);
            let rows_done = rows_s.clone();
            let was_edit = editing_existing_id.is_some();

            coord_s.spawn_scoped(
                &rt_s,
                async move {
                    save_custom_window_rules_validated(&dir_bg, &next_bg)
                        .await
                        .map_err(|e| e.to_string())?;
                    let reload_err = if let Some(client) = niri_client {
                        client
                            .action(NiriAction::LoadConfigFile { path: None })
                            .await
                            .err()
                            .map(|e| e.to_string())
                    } else {
                        None
                    };
                    Ok::<(Vec<CustomWindowRule>, Option<String>), String>((next_bg, reload_err))
                },
                move |res| {
                    busy_done.set(false);
                    match res {
                        Ok((saved, reload_err)) => {
                            *state_done.borrow_mut() = saved;
                            rst_done();
                            val_done();
                            if let Some(re) = reload_err {
                                st_done.add_css_class("error");
                                let base = tr(
                                    loc,
                                    "窗口规则已保存至 custom-window-rules.kdl，但 Niri 热重载失败",
                                    "Window rule saved to custom-window-rules.kdl, but Niri reload failed",
                                );
                                let msg = format!("{base} ({re})");
                                st_done.set_text(&msg);
                                coord_done.toast(&msg);
                            } else {
                                st_done.remove_css_class("error");
                                let msg = if was_edit {
                                    tr(
                                        loc,
                                        "窗口规则修改已通过校验并保存至 custom-window-rules.kdl。",
                                        "Window rule updated, validated, and saved to custom-window-rules.kdl.",
                                    )
                                } else {
                                    tr(
                                        loc,
                                        "新窗口规则已通过校验并保存至 custom-window-rules.kdl。",
                                        "Custom window rule validated and saved to custom-window-rules.kdl.",
                                    )
                                };
                                st_done.set_text(msg);
                                coord_done.toast(msg);
                            }
                            if let Some(slot) = rows_done.upgrade()
                                && let Some(ref cb) = *slot.borrow()
                            {
                                cb();
                            }
                        }
                        Err(err) => {
                            val_done();
                            st_done.add_css_class("error");
                            let base = tr(
                                loc,
                                "Niri 配置校验失败，已拦截写入并保留原有 custom-window-rules.kdl。",
                                "Niri config validation failed; custom-window-rules.kdl left unchanged.",
                            );
                            let msg = format!("{base} ({err})");
                            st_done.set_text(&msg);
                            coord_done.toast(&msg);
                            if let Some(slot) = rows_done.upgrade()
                                && let Some(ref cb) = *slot.borrow()
                            {
                                cb();
                            }
                        }
                    }
                },
            );
        });
    }

    // Companion Card 2 ("niri-live-windows"): Live Running Niri Window Picker
    // Lets users pick any currently open window to auto-fill exact `^app_id$` without opening a terminal,
    // and naturally fills the lower viewport of the Window Rules sub-tab.
    let (live_card, live_hdr, live_body) = build_section_card(
        tr(loc, "当前运行窗口一键取样", "Pick from Running Niri Windows"),
        Some(tr(
            loc,
            "无需打开终端查询应用标识，直接从当前打开的 Niri 窗口中点击「填入规则」即可自动生成精确正则。",
            "Inspect live Niri windows and click Fill Rule to populate exact app-id regex without opening a terminal.",
        )),
    );
    live_card.set_vexpand(true);
    live_body.set_vexpand(true);

    let live_count_badge = gtk4::Label::new(Some(&format_live_windows_badge(0, loc)));
    live_count_badge.add_css_class("nd-badge");
    live_count_badge.add_css_class("nd-tabular");
    let live_refresh_btn = make_pill_button(tr(loc, "刷新窗口列表", "Refresh Windows"), false);
    live_hdr.append(&live_count_badge);
    live_hdr.append(&live_refresh_btn);

    let live_list_box = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    live_list_box.set_hexpand(true);
    live_list_box.set_vexpand(true);
    let live_scroll = gtk4::ScrolledWindow::builder()
        .hscrollbar_policy(gtk4::PolicyType::Never)
        .vscrollbar_policy(gtk4::PolicyType::Automatic)
        .min_content_height(180)
        .hexpand(true)
        .vexpand(true)
        .child(&live_list_box)
        .build();
    live_body.append(&live_scroll);

    let render_live_windows: Rc<dyn Fn(Result<Vec<NiriWindow>, String>)> = {
        let list_w = live_list_box;
        let badge_w = live_count_badge;
        let ne = ne_pick;
        let ae = ae_pick;
        let te = te_pick;
        let wse = wse_pick;
        let b_save = b_save_pick;
        let b_cancel = b_cancel_pick;
        let st_lbl = st_pick;
        let disc_w = disc_pick;
        let edit_id = edit_id_pick;
        let busy_r = busy_pick;
        let val_fn = val_pick;
        let rst_fn = Rc::clone(&reset_form_fn);
        let coord_p = coord.clone();
        let ro = runtime.read_only_mode;

        Rc::new(move |res: Result<Vec<NiriWindow>, String>| {
            clear_box_children(&list_w);
            match res {
                Ok(mut windows) => {
                    windows.retain(|w| {
                        w.app_id
                            .as_deref()
                            .is_some_and(|s| !s.trim().is_empty())
                    });
                    windows.sort_by(|a, b| {
                        b.is_focused
                            .cmp(&a.is_focused)
                            .then_with(|| a.app_id.cmp(&b.app_id))
                            .then_with(|| a.id.cmp(&b.id))
                    });
                    badge_w.set_text(&format_live_windows_badge(windows.len(), loc));
                    if windows.is_empty() {
                        let empty = build_empty_state(
                            "preferences-system-windows-symbolic",
                            tr(loc, "当前没有检测到运行中的窗口", "No Running Windows Detected"),
                            tr(
                                loc,
                                "打开需要定制规则的应用后点击「刷新窗口列表」，即可一键提取精确的应用标识。",
                                "Open an application you want to customize and click Refresh Windows to pick its exact app-id.",
                            ),
                        );
                        empty.set_vexpand(true);
                        empty.set_valign(gtk4::Align::Center);
                        list_w.append(&empty);
                        return;
                    }

                    let win_list = build_list();
                    for win in windows {
                        let app_id = win.app_id.unwrap_or_default();
                        let title = win.title.unwrap_or_default();

                        let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
                        row.add_css_class("nd-row");
                        row.add_css_class("compact");
                        row.set_hexpand(true);

                        let col = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
                        col.set_hexpand(true);

                        let title_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
                        let id_lbl = gtk4::Label::new(Some(&app_id));
                        id_lbl.add_css_class("nd-row-title");
                        id_lbl.add_css_class("nd-user-content");
                        id_lbl.set_halign(gtk4::Align::Start);
                        configure_ellipsize(&id_lbl, 38);
                        title_row.append(&id_lbl);

                        if win.is_floating {
                            let fl_b = gtk4::Label::new(Some(tr(loc, "悬浮", "Floating")));
                            fl_b.add_css_class("nd-badge");
                            fl_b.add_css_class("nd-badge-accent");
                            title_row.append(&fl_b);
                        }
                        if win.is_focused {
                            let foc_b = gtk4::Label::new(Some(tr(loc, "当前焦点", "Focused")));
                            foc_b.add_css_class("nd-badge");
                            foc_b.add_css_class("nd-badge-ok");
                            title_row.append(&foc_b);
                        }
                        col.append(&title_row);

                        if !title.trim().is_empty() {
                            let t_lbl = gtk4::Label::new(Some(title.trim()));
                            t_lbl.add_css_class("nd-caption");
                            t_lbl.add_css_class("nd-user-content");
                            t_lbl.set_halign(gtk4::Align::Start);
                            t_lbl.set_tooltip_text(Some(title.trim()));
                            configure_ellipsize(&t_lbl, 56);
                            col.append(&t_lbl);
                        }

                        let pick_btn = make_pill_button(tr(loc, "填入规则", "Fill Rule"), false);
                        pick_btn.set_valign(gtk4::Align::Center);
                        if ro {
                            pick_btn.set_sensitive(false);
                            pick_btn.set_tooltip_text(Some(ro_tip));
                        } else {
                            let app_id_c = app_id.clone();
                            let ne_c = ne.clone();
                            let ae_c = ae.clone();
                            let te_c = te.clone();
                            let wse_c = wse.clone();
                            let bs_c = b_save.clone();
                            let bc_c = b_cancel.clone();
                            let st_c = st_lbl.clone();
                            let disc_c = disc_w.clone();
                            let eid_c = Rc::clone(&edit_id);
                            let busy_c = Rc::clone(&busy_r);
                            let val_c = Rc::clone(&val_fn);
                            let rst_c = Rc::clone(&rst_fn);
                            let coord_c = coord_p.clone();
                            pick_btn.connect_clicked(move |_| {
                                if busy_c.get() {
                                    return;
                                }
                                rst_c();
                                set_disclosure_expanded(&disc_c, true);
                                *eid_c.borrow_mut() = None;
                                ne_c.set_text(&app_id_c);
                                ae_c.set_text(&escape_exact_regex_anchor(&app_id_c));
                                te_c.set_text("");
                                wse_c.set_text("");
                                bs_c.set_label(tr(loc, "校验并添加规则", "Validate & Add Rule"));
                                bc_c.set_visible(false);
                                val_c();
                                let msg = format_picked_window_status(&app_id_c, loc);
                                st_c.remove_css_class("error");
                                st_c.set_text(&msg);
                                coord_c.toast(&msg);
                                let _ = ae_c.grab_focus();
                            });
                        }

                        row.append(&col);
                        row.append(&pick_btn);
                        win_list.append(&row);
                    }
                    list_w.append(&win_list);
                }
                Err(_) => {
                    badge_w.set_text(&format_live_windows_badge(0, loc));
                    let empty = build_empty_state(
                        "preferences-system-windows-symbolic",
                        tr(loc, "当前未连接实时 Niri 会话", "Live Niri Session Unavailable"),
                        tr(
                            loc,
                            "预览模式或未检测到 Niri 会话总线，可直接在上方的输入框或模板中手动配置窗口规则。",
                            "Live Niri IPC is unavailable in preview mode; you can still author rules directly above.",
                        ),
                    );
                    empty.set_vexpand(true);
                    empty.set_valign(gtk4::Align::Center);
                    list_w.append(&empty);
                }
            }
        })
    };

    let fetch_live_windows: Rc<dyn Fn()> = {
        let rt = runtime.clone();
        let coord_f = coord.clone();
        let render_f = Rc::clone(&render_live_windows);
        let btn_f = live_refresh_btn.clone();
        Rc::new(move || {
            let Some(client) = rt.niri.clone() else {
                render_f(Err("no niri client".into()));
                return;
            };
            btn_f.set_sensitive(false);
            let btn_done = btn_f.clone();
            let render_done = Rc::clone(&render_f);
            coord_f.spawn_scoped(
                &rt,
                async move { client.windows().await.map_err(|e| e.to_string()) },
                move |res| {
                    btn_done.set_sensitive(true);
                    render_done(res);
                },
            );
        })
    };
    {
        let f = Rc::clone(&fetch_live_windows);
        live_refresh_btn.connect_clicked(move |_| f());
    }
    fetch_live_windows();

    (card, live_card)
}

#[cfg(test)]
mod tests {
    use super::*;
    use niridesk_design::validate_single_language_copy;

    #[test]
    fn ratio_rounding_and_fallback_name_preserve_existing_values() {
        // 0.87 MUST stay 0.87 (never snap down to 0.85!).
        let rounded = round_rule_ratio(0.87, MIN_WINDOW_RULE_OPACITY, MAX_WINDOW_RULE_OPACITY);
        assert!((rounded - 0.87).abs() < 0.0001);

        // Editing an existing rule with empty input keeps its existing name instead of `len() + 1`.
        assert_eq!(
            resolve_window_rule_name("", Some("Keep Me"), "^firefox$", 5, UiLocale::EnUs),
            "Keep Me"
        );
        // Editing an existing rule whose previous name was empty falls back to app_pat.
        assert_eq!(
            resolve_window_rule_name("   ", Some(""), "^firefox$", 5, UiLocale::EnUs),
            "^firefox$"
        );
        // Creating a new rule with empty name uses 1-based index.
        assert_eq!(
            resolve_window_rule_name("", None, "^firefox$", 3, UiLocale::EnUs),
            "Window Rule #03"
        );
        assert_eq!(
            resolve_window_rule_name("", None, "^firefox$", 3, UiLocale::ZhCn),
            "窗口规则 #03"
        );
        assert_eq!(
            escape_exact_regex_anchor("org.keepassxc.KeePassXC"),
            r"^org\.keepassxc\.KeePassXC$"
        );
        assert_eq!(escape_exact_regex_anchor("Alacritty"), "^Alacritty$");
        assert!(validate_window_rule_regex(&escape_exact_regex_anchor("app[1]+(test)")).is_ok());
    }

    #[test]
    fn window_rules_ui_copy_and_badges_stay_strictly_single_language() {
        for loc in UiLocale::ALL {
            assert_eq!(
                validate_single_language_copy(loc, &format_live_windows_badge(4, loc)),
                Ok(())
            );
            assert_eq!(
                validate_single_language_copy(loc, &format_rules_badge(&[], loc)),
                Ok(())
            );
            assert_eq!(
                validate_single_language_copy(loc, &format_opacity_badge(0.9, loc)),
                Ok(())
            );
            assert_eq!(
                validate_single_language_copy(loc, &format_width_badge(0.67, loc)),
                Ok(())
            );

            for s in [
                tr(loc, "Niri 应用窗口规则可视化构建", "Visual Niri Custom Window Rules"),
                tr(
                    loc,
                    "按应用标识与标题正则定制悬浮、最大化、全屏、透明度、列宽比例、目标工作区与防录屏隐私屏蔽，写入 custom-window-rules.kdl 前自动校验语法。",
                    "Customize per-app floating, maximized, fullscreen, opacity, column width, workspace placement, and screencast privacy block-out in custom-window-rules.kdl with niri validate gating.",
                ),
                tr(loc, "新建或编辑应用窗口规则", "Create or Edit Application Window Rule"),
                tr(loc, "规则名称（可选）", "Rule name (optional)"),
                tr(
                    loc,
                    "应用标识正则（必填，如：^Alacritty$）",
                    "App ID regex (required, e.g. ^firefox$)",
                ),
                tr(
                    loc,
                    "窗口标题正则（可选，如：^画中画$）",
                    "Title regex (optional, e.g. ^Picture)",
                ),
                tr(
                    loc,
                    "打开工作区（可选，如：2）",
                    "Workspace (optional, e.g. work or 2)",
                ),
                tr(loc, "默认悬浮", "Open Floating"),
                tr(loc, "默认最大化", "Open Maximized"),
                tr(loc, "默认全屏", "Open Fullscreen"),
                tr(loc, "防录屏隐私屏蔽", "Block from Screencast"),
                tr(loc, "自定义透明度", "Custom Opacity"),
                tr(loc, "默认列宽比例", "Column Width"),
                tr(loc, "防录屏隐私", "Screencast Block"),
                tr(loc, "校验并添加规则", "Validate & Add Rule"),
                tr(loc, "校验并保存修改", "Validate & Save Changes"),
                tr(loc, "取消编辑", "Cancel Edit"),
                tr(loc, "编辑", "Edit"),
                tr(loc, "删除", "Delete"),
                tr(
                    loc,
                    "修改仅写入独立的 custom-window-rules.kdl，并通过 Niri 语法校验后热重载生效。",
                    "Persisted exclusively in isolated custom-window-rules.kdl and hot-reloaded after niri validate passes.",
                ),
                tr(
                    loc,
                    "Niri 配置校验失败，已拦截写入并保留原有 custom-window-rules.kdl。",
                    "Niri config validation failed; custom-window-rules.kdl left unchanged.",
                ),
            ] {
                assert_eq!(
                    validate_single_language_copy(loc, s),
                    Ok(()),
                    "copy violation ({loc}): {s:?}"
                );
            }
        }
    }

    #[test]
    fn all_four_window_rule_templates_have_exact_expected_matchers_and_validate() {
        assert_eq!(WINDOW_RULE_TEMPLATES.len(), 4);

        let game = WINDOW_RULE_TEMPLATES[0].to_rule(UiLocale::EnUs);
        assert_eq!(game.app_id_regex, r"^(steam_app_|gamescope)");
        assert!(game.title_regex.is_none());
        assert!(game.open_fullscreen);
        assert!(!game.open_floating);

        let pip = WINDOW_RULE_TEMPLATES[1].to_rule(UiLocale::EnUs);
        assert_eq!(pip.app_id_regex, ".*");
        assert_eq!(pip.title_regex.as_deref(), Some(r"^(Picture-in-Picture|画中画)$"));
        assert!(pip.open_floating);
        assert!(!pip.open_fullscreen);

        let privacy = WINDOW_RULE_TEMPLATES[2].to_rule(UiLocale::EnUs);
        assert_eq!(privacy.app_id_regex, r"^(org\.keepassxc\.KeePassXC|Bitwarden)$");
        assert!(privacy.title_regex.is_none());
        assert!(privacy.block_out_from_screencast);

        let utility = WINDOW_RULE_TEMPLATES[3].to_rule(UiLocale::EnUs);
        assert_eq!(
            utility.app_id_regex,
            r"^(pavucontrol|nm-connection-editor|blueman-manager)$"
        );
        assert!(utility.title_regex.is_none());
        assert!(utility.open_floating);

        for tpl in WINDOW_RULE_TEMPLATES {
            for loc in UiLocale::ALL {
                let candidate = tpl.to_rule(loc);
                validate_window_rule_regex(&candidate.app_id_regex)
                    .unwrap_or_else(|e| panic!("invalid app_id_regex for {}: {e}", tpl.id));
                if let Some(ref title_pat) = candidate.title_regex {
                    validate_window_rule_regex(title_pat)
                        .unwrap_or_else(|e| panic!("invalid title_regex for {}: {e}", tpl.id));
                }
                let normalized = validate_custom_window_rule(&candidate)
                    .unwrap_or_else(|e| panic!("template {} failed rule validation: {e}", tpl.id));
                assert!(normalized.enabled);
                assert_eq!(normalized.name, tpl.label(loc));
            }
        }
    }

    #[test]
    fn window_rule_template_labels_tooltips_and_status_are_strictly_single_language() {
        for loc in UiLocale::ALL {
            assert_eq!(
                validate_single_language_copy(loc, tr(loc, "常用模板", "Templates")),
                Ok(())
            );
            for tpl in WINDOW_RULE_TEMPLATES {
                assert_eq!(
                    validate_single_language_copy(loc, tpl.label(loc)),
                    Ok(()),
                    "template label violation ({loc}, {})",
                    tpl.id
                );
                assert_eq!(
                    validate_single_language_copy(loc, tpl.tooltip(loc)),
                    Ok(()),
                    "template tooltip violation ({loc}, {})",
                    tpl.id
                );
                assert_eq!(
                    validate_single_language_copy(loc, &format_template_applied_status(tpl, loc)),
                    Ok(()),
                    "template status violation ({loc}, {})",
                    tpl.id
                );
            }
        }
    }

    #[test]
    fn window_rule_templates_render_valid_isolated_kdl_blocks() {
        let rules: Vec<CustomWindowRule> = WINDOW_RULE_TEMPLATES
            .iter()
            .map(|tpl| tpl.to_rule(UiLocale::EnUs))
            .collect();
        let kdl = niridesk_sys::window_rules::render_custom_window_rules_block(&rules)
            .expect("templates must render valid KDL block");
        assert!(kdl.contains(r#"match app-id="^(steam_app_|gamescope)""#));
        assert!(kdl.contains("open-fullscreen true"));
        assert!(kdl.contains(r#"match app-id=".*" title="^(Picture-in-Picture|画中画)$""#));
        assert!(kdl.contains("open-floating true"));
        assert!(kdl.contains(r#"match app-id="^(org\\.keepassxc\\.KeePassXC|Bitwarden)$""#));
        assert!(kdl.contains(r#"block-out-from "screen-capture""#));
        assert!(kdl.contains(r#"match app-id="^(pavucontrol|nm-connection-editor|blueman-manager)$""#));
    }

    #[test]
    fn window_rule_templates_have_unique_ids_and_non_conflicting_defaults() {
        let mut seen = std::collections::HashSet::new();
        for tpl in WINDOW_RULE_TEMPLATES {
            assert!(
                seen.insert(tpl.id),
                "duplicate window rule template id: {}",
                tpl.id
            );
            assert!(
                !(tpl.open_floating && tpl.open_fullscreen),
                "template {} must not conflict floating + fullscreen",
                tpl.id
            );
            assert!(
                !(tpl.open_maximized && tpl.open_fullscreen),
                "template {} must not conflict maximized + fullscreen",
                tpl.id
            );
            assert!(tpl.opacity.is_none());
            assert!(tpl.default_column_width_proportion.is_none());
            assert!(tpl.open_on_workspace.is_none());
        }
    }
}
