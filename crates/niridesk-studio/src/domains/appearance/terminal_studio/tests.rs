//! Unit tests for `appearance::terminal_studio` single-language copy and GTK4 CSS blacklist.
//!
//! - **What this file owns**: Static copy audit across `UiLocale::ALL` and GTK4 forbidden CSS
//!   checks on `format_terminal_preview_css`.
//! - **Safety boundaries**: Pure headless tests; zero GTK display initialization or file writes.

use niridesk_design::{ColorMode, EyeCareMode, find_preset, tr, validate_single_language_copy};
use niridesk_ipc::UiLocale;

use super::preview_and_helpers::{
    finite_clamp_f32, format_opacity_badge, format_terminal_preview_css,
};

#[test]
fn terminal_studio_copy_passes_strict_single_language_audit() {
    for loc in UiLocale::ALL {
        for s in [
            tr(loc, "终端与外壳控制中心", "Terminal & Shell Studio"),
            tr(
                loc,
                "动态探测已安装终端并切换默认目标，实时预览字体、透明度与光标样式，统一写入隔离式覆盖配置。",
                "Switch your default terminal emulator, preview typography, opacity, and cursor shape in real time, and apply isolated overrides.",
            ),
            tr(loc, "刷新探测", "Refresh"),
            tr(loc, "终端模拟器切换", "Installed Terminal Switcher"),
            tr(loc, "当前默认 (Mod+Return)", "Default (Mod+Return)"),
            tr(loc, "已安装", "Installed"),
            tr(loc, "未安装", "Not Installed"),
            tr(loc, "默认目标", "Active Default"),
            tr(loc, "设为默认", "Set Default"),
            tr(loc, "测试启动", "Test Launch"),
            tr(loc, "前往安装", "Install"),
            tr(loc, "实时终端效果预览", "Live Terminal Preview"),
            tr(loc, "排版、透明与光标", "Typography, Opacity & Cursor"),
            tr(loc, "终端等宽字体", "Monospace Font"),
            tr(loc, "跟随系统默认等宽字体", "System Default Monospace"),
            tr(loc, "字号与行高微调", "Font Size & Line Offset"),
            tr(loc, "背景不透明度", "Background Opacity"),
            tr(loc, "窗口水平与垂直内边距", "Inner Padding (X / Y)"),
            tr(loc, "动态网格自适应边距", "Dynamic Padding"),
            tr(loc, "光标形态", "Cursor Shape"),
            tr(loc, "竖线", "Beam"),
            tr(loc, "方块", "Block"),
            tr(loc, "下划线", "Underline"),
            tr(loc, "光标闪烁策略", "Cursor Blinking"),
            tr(loc, "开启", "On"),
            tr(loc, "关闭", "Off"),
            tr(loc, "常闪", "Always"),
            tr(loc, "失焦时为空心光标", "Hollow When Unfocused"),
            tr(loc, "滚动、主题与环境", "Scrollback, Theme & Shell"),
            tr(loc, "回滚缓冲区行数", "Scrollback Lines"),
            tr(loc, "选中文本自动复制", "Copy on Select"),
            tr(loc, "视觉闪烁响铃提示", "Visual Bell"),
            tr(loc, "窗口装饰栏", "Decorations"),
            tr(loc, "无边框", "None"),
            tr(loc, "标题栏", "Full"),
            tr(loc, "跟随 NiriDesk 主题配色", "Follow NiriDesk Theme"),
            tr(loc, "应用或重置覆盖配置", "Apply or Reset Overrides"),
            tr(loc, "恢复默认", "Reset Defaults"),
            tr(loc, "应用终端配置", "Apply Terminal Config"),
            tr(loc, "当前登录终端", "Current Login Shell"),
            tr(loc, "切换登录终端", "Switch Login Shell"),
            tr(loc, "命令提示符状态", "Prompt Engine Status"),
            tr(loc, "已启用", "Configured"),
            tr(loc, "已安装 · 默认预设", "Installed · Default"),
            tr(loc, "未检测到终端", "No Terminal"),
            tr(loc, "Fontconfig 不可用", "Fontconfig Unavailable"),
            tr(loc, "无 Nerd Font", "No Nerd Font"),
            tr(loc, "Nerd Font 已就绪 (4)", "Nerd Font Ready (4)"),
        ] {
            assert_eq!(
                validate_single_language_copy(loc, s),
                Ok(()),
                "copy violation ({loc:?}): {s:?}"
            );
        }
    }
}

#[test]
fn terminal_preview_css_passes_gtk4_blacklist() {
    let theme = find_preset("niridesk_architectural")
        .unwrap()
        .resolve(ColorMode::Dark, EyeCareMode::Comfort, false);
    let css = format_terminal_preview_css(&theme, 0.92, true);
    let mut violations = Vec::new();
    for forbidden in crate::style::FORBIDDEN_GTK4_CSS_PROPERTIES {
        if css.to_ascii_lowercase().contains(forbidden) {
            violations.push(forbidden);
        }
    }
    assert!(violations.is_empty(), "CSS blacklist hits: {violations:?}");
    assert!(css.contains(".nd-terminal-preview"));
    assert!(css.contains(".nd-terminal-preview-bar"));
    assert!(css.contains(".nd-terminal-preview-body"));
}

#[test]
fn finite_clamp_f32_guards_swapped_and_non_finite_bounds() {
    assert_eq!(finite_clamp_f32(0.8, 0.4, 1.0, 0.94), 0.8);
    assert_eq!(finite_clamp_f32(f32::NAN, 0.4, 1.0, 0.94), 0.94);
    assert_eq!(finite_clamp_f32(0.8, 1.0, 0.4, 0.94), 0.8);
    assert_eq!(finite_clamp_f32(f32::NAN, 1.0, 0.4, f32::NAN), 0.4);
    assert_eq!(finite_clamp_f32(0.2, 0.4, f32::NAN, 0.94), 0.4);
    assert_eq!(finite_clamp_f32(0.2, f32::INFINITY, 1.0, 0.94), 1.0);
    assert_eq!(finite_clamp_f32(0.8, f32::NAN, f32::INFINITY, 0.94), 0.94);
    assert_eq!(finite_clamp_f32(f32::NAN, f32::NAN, f32::INFINITY, f32::NAN), 0.0);
    assert_eq!(format_opacity_badge(f32::NAN), "94%");
}
