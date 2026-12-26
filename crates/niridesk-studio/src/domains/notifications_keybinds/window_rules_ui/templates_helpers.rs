//! Starter templates, badge formatters, regex escaping, and switch row builder for
//! `notifications_keybinds::window_rules_ui`.

use gtk4::prelude::*;
use niridesk_ipc::UiLocale;
use niridesk_sys::{
    CustomWindowRule, MAX_WINDOW_RULE_COLUMN_PROPORTION, MAX_WINDOW_RULE_OPACITY,
    MIN_WINDOW_RULE_COLUMN_PROPORTION, MIN_WINDOW_RULE_OPACITY,
};

use crate::domains::set_pointer;

/// Curated 1-click starter template that pre-fills the custom window rule composer.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct WindowRuleTemplate {
    pub(super) id: &'static str,
    pub(super) label_zh: &'static str,
    pub(super) label_en: &'static str,
    pub(super) tooltip_zh: &'static str,
    pub(super) tooltip_en: &'static str,
    pub(super) app_id_regex: &'static str,
    pub(super) title_regex: Option<&'static str>,
    pub(super) open_floating: bool,
    pub(super) open_maximized: bool,
    pub(super) open_fullscreen: bool,
    pub(super) block_out_from_screencast: bool,
    pub(super) opacity: Option<f32>,
    pub(super) default_column_width_proportion: Option<f32>,
    pub(super) open_on_workspace: Option<&'static str>,
}

impl WindowRuleTemplate {
    pub(super) const fn label(self, loc: UiLocale) -> &'static str {
        if loc.is_zh() {
            self.label_zh
        } else {
            self.label_en
        }
    }

    pub(super) const fn tooltip(self, loc: UiLocale) -> &'static str {
        if loc.is_zh() {
            self.tooltip_zh
        } else {
            self.tooltip_en
        }
    }

    /// Build a validated candidate [`CustomWindowRule`] from this starter template.
    #[cfg(test)]
    pub(super) fn to_rule(self, loc: UiLocale) -> CustomWindowRule {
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
pub(super) const WINDOW_RULE_TEMPLATES: [WindowRuleTemplate; 4] = [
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

pub(super) fn format_template_applied_status(tpl: WindowRuleTemplate, loc: UiLocale) -> String {
    if loc.is_zh() {
        format!("已预填“{}”模板，可微调后点击校验并添加规则。", tpl.label(loc))
    } else {
        format!(
            "Pre-filled \"{}\" template; tweak if needed, then click Validate & Add Rule.",
            tpl.label(loc)
        )
    }
}

pub(super) fn format_workspace_badge(ws: &str, loc: UiLocale) -> String {
    if loc.is_zh() {
        format!("指定工作区：{ws}")
    } else {
        format!("Workspace: {ws}")
    }
}

/// Resolve the display name for a saved window rule without falling back to `len() + 1`
/// when editing an existing rule.
pub(super) fn resolve_window_rule_name(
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

pub(super) fn round_rule_ratio(raw: f64, min: f32, max: f32) -> f32 {
    let safe_min = if min.is_finite() { f64::from(min) } else { 0.0 };
    let safe_max = if max.is_finite() && f64::from(max) >= safe_min {
        f64::from(max)
    } else {
        safe_min.max(1.0)
    };
    if !raw.is_finite() {
        return safe_min as f32;
    }
    ((raw * 100.0).round() / 100.0).clamp(safe_min, safe_max) as f32
}

pub(super) fn format_rules_badge(rules: &[CustomWindowRule], loc: UiLocale) -> String {
    let enabled_count = rules.iter().filter(|r| r.enabled).count();
    if loc.is_zh() {
        format!("{enabled_count} / {} 条已启用", rules.len())
    } else {
        format!("{enabled_count} / {} Active", rules.len())
    }
}

pub(super) fn format_opacity_badge(opacity: f32, loc: UiLocale) -> String {
    let safe = if opacity.is_finite() {
        opacity.clamp(MIN_WINDOW_RULE_OPACITY, MAX_WINDOW_RULE_OPACITY)
    } else {
        MIN_WINDOW_RULE_OPACITY
    };
    let pct = (safe * 100.0).round() as u32;
    if loc.is_zh() {
        format!("透明度 {pct}%")
    } else {
        format!("Opacity {pct}%")
    }
}

pub(super) fn format_width_badge(prop: f32, loc: UiLocale) -> String {
    let safe = if prop.is_finite() {
        prop.clamp(
            MIN_WINDOW_RULE_COLUMN_PROPORTION,
            MAX_WINDOW_RULE_COLUMN_PROPORTION,
        )
    } else {
        MIN_WINDOW_RULE_COLUMN_PROPORTION
    };
    let pct = (safe * 100.0).round() as u32;
    if loc.is_zh() {
        format!("列宽 {pct}%")
    } else {
        format!("Width {pct}%")
    }
}

pub(super) fn make_labeled_switch(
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

pub(super) fn format_live_windows_badge(count: usize, loc: UiLocale) -> String {
    if loc.is_zh() {
        format!("{count} 个运行窗口")
    } else {
        format!("{count} Open")
    }
}

pub(super) fn format_picked_window_status(app_id: &str, loc: UiLocale) -> String {
    if loc.is_zh() {
        format!("已自动填入运行中窗口“{app_id}”的精确匹配正则，勾选所需行为后点击校验并添加即可。")
    } else {
        format!("Filled exact regex for running window \"{app_id}\"; pick behavior flags and click Validate & Add Rule.")
    }
}

