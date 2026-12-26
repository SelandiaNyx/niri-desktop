//! Unit tests for `appearance::terminal_studio` pure helpers, invariants, CSS safety, and copy.
//!
//! - **What this file owns**: Pure headless unit tests covering compile-time invariants,
//!   single-language copy audits across `UiLocale::ALL`, GTK4 CSS blacklist checks across all 19
//!   presets × color/eye-care/contrast modes, numeric clamp/badge formatting bounds, cursor glyph
//!   invariants, and Bidi/control/Unicode-whitespace sanitization for error and shell display text.
//! - **Safety boundaries**: Pure headless Rust tests; zero GTK display initialization, zero
//!   `env::set_var`, zero hardcoded host paths, and zero filesystem writes.

use std::path::Path;

use niridesk_design::{
    ColorMode, EyeCareMode, PRESETS, find_preset, tr, validate_single_language_copy,
};
use niridesk_ipc::UiLocale;
use niridesk_sys::{TerminalCursorShape, TerminalKind, TerminalStudioPrefs};

use super::card::sanitize_terminal_error;
use super::preview_and_helpers::{
    FEATURED_TERMINALS, cursor_glyph, finite_clamp_f32, format_opacity_badge,
    format_preview_meta_badge, format_terminal_preview_css, initial_preview_deco_label,
};
use super::snapshot_and_tiles::{
    format_set_default_error_toast, format_terminal_preview_title, format_test_launch_error_toast,
};

/// `(val, min, max, fallback, expected)` case for [`finite_clamp_f32`].
type ClampCase = (f32, f32, f32, f32, f32);
/// `(opacity, expected_badge)` case for [`format_opacity_badge`].
type OpacityBadgeCase = (f32, &'static str);
/// `(opacity, font_size_pt, expected_badge)` case for [`format_preview_meta_badge`].
type MetaBadgeCase = (f32, f32, &'static str);

/// Exact canonical 17 Unicode Bidi override/isolate and invisible format scalar values.
const ALL_17_BIDI_CHARS: [char; 17] = [
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}', '\u{202B}',
    '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}',
    '\u{FEFF}',
];

/// Unicode whitespace characters that must collapse to a single ASCII space before control stripping.
const UNICODE_WHITESPACE_SAMPLES: [char; 23] = [
    ' ', '\t', '\n', '\r', '\u{000B}', '\u{000C}', '\u{0085}', '\u{00A0}', '\u{1680}', '\u{2000}',
    '\u{2001}', '\u{2002}', '\u{2003}', '\u{2004}', '\u{2005}', '\u{2006}', '\u{2007}', '\u{2008}',
    '\u{2009}', '\u{200A}', '\u{2028}', '\u{2029}', '\u{3000}',
];

const fn is_strictly_ascending_chars<const N: usize>(chars: [char; N]) -> bool {
    let mut i = 1;
    while i < N {
        if (chars[i - 1] as u32) >= (chars[i] as u32) {
            return false;
        }
        i += 1;
    }
    true
}

const fn featured_terminals_are_unique() -> bool {
    let mut i = 0;
    while i < FEATURED_TERMINALS.len() {
        let mut j = i + 1;
        while j < FEATURED_TERMINALS.len() {
            if (FEATURED_TERMINALS[i] as u8) == (FEATURED_TERMINALS[j] as u8) {
                return false;
            }
            j += 1;
        }
        i += 1;
    }
    true
}

const fn all_featured_have_non_empty_metadata() -> bool {
    let mut i = 0;
    while i < FEATURED_TERMINALS.len() {
        if FEATURED_TERMINALS[i].binary_name().is_empty()
            || FEATURED_TERMINALS[i].display_name().is_empty()
        {
            return false;
        }
        i += 1;
    }
    true
}

#[test]
fn compile_time_invariants_hold() {
    const { assert!(FEATURED_TERMINALS.len() == 5) };
    const { assert!(TerminalKind::ALL.len() == 7) };
    const { assert!(FEATURED_TERMINALS.len() <= TerminalKind::ALL.len()) };
    const { assert!(featured_terminals_are_unique()) };
    const { assert!(all_featured_have_non_empty_metadata()) };
    const { assert!(ALL_17_BIDI_CHARS.len() == 17) };
    const { assert!(is_strictly_ascending_chars(ALL_17_BIDI_CHARS)) };
    const { assert!(PRESETS.len() == 19) };
    const { assert!(ColorMode::ALL.len() == 2) };
    const { assert!(EyeCareMode::ALL.len() == 3) };
    const { assert!(UiLocale::ALL.len() == 2) };
}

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
            tr(loc, "探测中…", "Probing…"),
            tr(loc, "探测字体…", "Fonts…"),
            tr(loc, "只读预览模式", "Read-only preview"),
            tr(loc, "刷新探测", "Refresh"),
            tr(loc, "终端模拟器切换", "Installed Terminal Switcher"),
            tr(loc, "当前默认 (Mod+Return)", "Default (Mod+Return)"),
            tr(loc, "已安装", "Installed"),
            tr(loc, "未安装", "Not Installed"),
            tr(loc, "可从软件仓库检索安装", "Available in Arch repositories"),
            tr(loc, "支持实时热重载覆盖配置", "Managed overrides · Live reload"),
            tr(loc, "支持统一覆盖配置", "Managed overrides"),
            tr(loc, "独立配置模式", "Standalone configuration"),
            tr(loc, "默认目标", "Active Default"),
            tr(loc, "设为默认", "Set Default"),
            tr(loc, "测试启动", "Test Launch"),
            tr(loc, "前往安装", "Install"),
            tr(loc, "实时终端效果预览", "Live Terminal Preview"),
            initial_preview_deco_label(loc),
            tr(loc, "排版、透明与光标", "Typography, Opacity & Cursor"),
            tr(loc, "终端等宽字体", "Monospace Font"),
            tr(loc, "跟随系统默认等宽字体", "System Default Monospace"),
            tr(loc, "字号与行高微调", "Font Size & Line Offset"),
            tr(
                loc,
                "字号 8–28pt，垂直行高偏移 -4 至 12",
                "Size 8–28 pt and vertical cell Y offset -4..12",
            ),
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
            tr(
                loc,
                "仅写入独立的覆盖片段，不破坏现有自定义配置",
                "Writes isolated override files without erasing custom config",
            ),
            tr(loc, "恢复默认", "Reset Defaults"),
            tr(loc, "应用终端配置", "Apply Terminal Config"),
            tr(loc, "当前登录终端", "Current Login Shell"),
            tr(
                loc,
                "点击右侧按钮前往账户与登录卡片切换默认登录终端",
                "Switch login shell safely in the Account & Login card",
            ),
            tr(loc, "切换登录终端", "Switch Login Shell"),
            tr(loc, "命令提示符状态", "Prompt Engine Status"),
            tr(loc, "检测中…", "Checking…"),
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
fn terminal_preview_css_passes_gtk4_blacklist_across_all_presets_and_modes() {
    for preset in &PRESETS {
        for mode in ColorMode::ALL {
            for eye in EyeCareMode::ALL {
                for high_contrast in [false, true] {
                    let theme = preset.resolve(mode, eye, high_contrast);
                    for show_bar in [false, true] {
                        let css = format_terminal_preview_css(&theme, 0.92, show_bar);
                        let lower = css.to_ascii_lowercase();
                        for forbidden in crate::style::FORBIDDEN_GTK4_CSS_PROPERTIES {
                            assert!(
                                !lower.contains(forbidden),
                                "CSS blacklist hit {forbidden:?} for preset={} mode={mode:?} eye={eye:?} hc={high_contrast}",
                                preset.id
                            );
                        }
                        for web_only in ["var(--", "color-mix(", ":root", "@media"] {
                            assert!(
                                !lower.contains(web_only),
                                "web-only CSS token {web_only:?} leaked into preview CSS"
                            );
                        }
                        assert!(css.contains(".nd-terminal-preview"));
                        assert!(css.contains(".nd-terminal-preview-bar"));
                        assert!(css.contains(".nd-terminal-preview-body"));
                        assert_eq!(css.matches('{').count(), 3);
                        assert_eq!(css.matches('}').count(), 3);
                        if show_bar {
                            assert!(css.contains("border-bottom: 1px solid "));
                        } else {
                            assert!(css.contains("border-bottom: 1px dashed transparent;"));
                        }
                        assert!(
                            !css.chars()
                                .any(|c| ALL_17_BIDI_CHARS.contains(&c) || (c.is_control() && c != '\n'))
                        );
                    }
                }
            }
        }
    }
}

#[test]
fn terminal_preview_css_clamps_malformed_and_extreme_opacity_values() {
    let theme = find_preset("niridesk_architectural")
        .expect("default preset must exist")
        .resolve(ColorMode::Dark, EyeCareMode::Comfort, false);

    let cases: [(f32, &str); 10] = [
        (f32::NAN, ", 0.94);"),
        (f32::INFINITY, ", 0.94);"),
        (f32::NEG_INFINITY, ", 0.94);"),
        (-10.0, ", 0.40);"),
        (0.0, ", 0.40);"),
        (0.39, ", 0.40);"),
        (0.40, ", 0.40);"),
        (0.75, ", 0.75);"),
        (1.50, ", 1.00);"),
        (f32::MAX, ", 1.00);"),
    ];
    for (opacity, expected_alpha_suffix) in cases {
        let css = format_terminal_preview_css(&theme, opacity, true);
        assert!(
            css.contains(expected_alpha_suffix),
            "opacity={opacity:?} expected suffix {expected_alpha_suffix:?} in {css}"
        );
    }
}

#[test]
fn finite_clamp_f32_guards_bounds_swapped_non_finite_and_extremes() {
    let cases: [ClampCase; 15] = [
        (0.8, 0.4, 1.0, 0.94, 0.8),
        (0.1, 0.4, 1.0, 0.94, 0.4),
        (2.5, 0.4, 1.0, 0.94, 1.0),
        (f32::NAN, 0.4, 1.0, 0.94, 0.94),
        (f32::INFINITY, 0.4, 1.0, 0.94, 0.94),
        (f32::NEG_INFINITY, 0.4, 1.0, 0.1, 0.4),
        (0.8, 1.0, 0.4, 0.94, 0.8),
        (f32::NAN, 1.0, 0.4, f32::NAN, 0.4),
        (0.2, 0.4, f32::NAN, 0.94, 0.4),
        (0.2, f32::INFINITY, 1.0, 0.94, 1.0),
        (0.8, f32::NAN, f32::INFINITY, 0.94, 0.94),
        (0.8, f32::NAN, f32::INFINITY, f32::NAN, 0.8),
        (f32::NAN, f32::NAN, f32::INFINITY, f32::NAN, 0.0),
        (f32::MAX, 0.4, 1.0, 0.94, 1.0),
        (f32::MIN, 0.4, 1.0, 0.94, 0.4),
    ];
    for (val, min, max, fallback, expected) in cases {
        assert_eq!(
            finite_clamp_f32(val, min, max, fallback),
            expected,
            "finite_clamp_f32({val:?}, {min:?}, {max:?}, {fallback:?})"
        );
    }
    assert_eq!(finite_clamp_f32(-0.0, 0.0, 1.0, 0.5), 0.0);
    assert_eq!(finite_clamp_f32(f32::MIN_POSITIVE, 0.0, 1.0, 0.5), f32::MIN_POSITIVE);
}

#[test]
fn opacity_and_meta_badges_clamp_and_format_cleanly() {
    let opacity_cases: [OpacityBadgeCase; 10] = [
        (f32::NAN, "94%"),
        (f32::INFINITY, "94%"),
        (f32::NEG_INFINITY, "94%"),
        (-5.0, "40%"),
        (0.0, "40%"),
        (0.40, "40%"),
        (0.935, "94%"),
        (0.94, "94%"),
        (1.0, "100%"),
        (f32::MAX, "100%"),
    ];
    for (opacity, expected) in opacity_cases {
        assert_eq!(format_opacity_badge(opacity), expected, "opacity={opacity:?}");
    }

    let meta_cases: [MetaBadgeCase; 10] = [
        (0.94, 11.5, "94% · 11.5pt"),
        (0.80, 12.0, "80% · 12pt"),
        (0.40, 8.0, "40% · 8pt"),
        (1.00, 28.0, "100% · 28pt"),
        (f32::NAN, f32::NAN, "94% · 11.5pt"),
        (f32::INFINITY, f32::NEG_INFINITY, "94% · 11.5pt"),
        (-1.0, 2.0, "40% · 8pt"),
        (9.0, 99.0, "100% · 28pt"),
        (0.92, 10.04, "92% · 10pt"),
        (0.92, 10.06, "92% · 10.1pt"),
    ];
    for (opacity, font_size_pt, expected) in meta_cases {
        let prefs = TerminalStudioPrefs {
            opacity,
            font_size_pt,
            ..TerminalStudioPrefs::default()
        };
        assert_eq!(
            format_preview_meta_badge(&prefs),
            expected,
            "opacity={opacity:?} font_size_pt={font_size_pt:?}"
        );
    }
}

#[test]
fn cursor_glyphs_and_featured_terminals_are_distinct_and_safe() {
    let glyphs = [
        cursor_glyph(TerminalCursorShape::Block),
        cursor_glyph(TerminalCursorShape::Beam),
        cursor_glyph(TerminalCursorShape::Underline),
    ];
    assert_eq!(glyphs, ["█", "▏", "_"]);
    for g in glyphs {
        assert!(!g.is_empty());
        assert!(!g.chars().any(|c| c.is_control() || c.is_whitespace() || ALL_17_BIDI_CHARS.contains(&c)));
    }
    assert_ne!(glyphs[0], glyphs[1]);
    assert_ne!(glyphs[1], glyphs[2]);
    assert_ne!(glyphs[0], glyphs[2]);

    assert_eq!(
        FEATURED_TERMINALS,
        [
            TerminalKind::Alacritty,
            TerminalKind::Foot,
            TerminalKind::Kitty,
            TerminalKind::Ghostty,
            TerminalKind::WezTerm,
        ]
    );
    for kind in FEATURED_TERMINALS {
        assert!(TerminalKind::ALL.contains(&kind));
    }
}

#[test]
fn sanitize_terminal_error_strips_all_17_bidi_controls_and_unicode_whitespace() {
    let mut all_bidi = String::new();
    for ch in ALL_17_BIDI_CHARS {
        all_bidi.push(ch);
    }
    assert_eq!(sanitize_terminal_error(&all_bidi, 64), "");

    let mut payload = String::from("  alpha");
    payload.push_str(&all_bidi);
    for ch in UNICODE_WHITESPACE_SAMPLES {
        payload.push(ch);
    }
    payload.push_str("beta\x00\x07\x1b\x7f\u{0080}\u{009F}gamma  ");
    assert_eq!(sanitize_terminal_error(&payload, 128), "alpha betagamma");

    // Hostile shell basename pattern matching `snapshot_and_tiles.rs` without hardcoded host paths.
    let hostile_shell = format!("dir{}zsh\u{202E}\n\t\x07", std::path::MAIN_SEPARATOR);
    let base = Path::new(&hostile_shell)
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("sh");
    assert_eq!(sanitize_terminal_error(base, 32), "zsh");

    // Scalar bounds, empty, CJK, and overflow cap checks.
    assert_eq!(sanitize_terminal_error("", 32), "");
    assert_eq!(sanitize_terminal_error("abc", 0), "");
    assert_eq!(sanitize_terminal_error("abc", 1), "…");
    assert_eq!(sanitize_terminal_error("a", 1), "a");
    assert_eq!(sanitize_terminal_error("你好世界测试", 4), "你好世…");
    assert_eq!(sanitize_terminal_error("ok", usize::MAX), "ok");
    let clean_ws: String = UNICODE_WHITESPACE_SAMPLES.into_iter().collect();
    assert_eq!(sanitize_terminal_error(&clean_ws, 32), "");
}

#[test]
fn tile_error_toasts_sanitize_bidi_controls_and_fallback_when_empty() {
    let dirty = "denied\u{202E}\n\t\x07\x1b[31m";
    for loc in UiLocale::ALL {
        let def_msg = format_set_default_error_toast(loc, dirty);
        let test_msg = format_test_launch_error_toast(loc, dirty);
        for msg in [&def_msg, &test_msg] {
            assert!(msg.contains("denied"), "expected sanitized text in {msg:?}");
            assert!(
                !msg.chars()
                    .any(|c| ALL_17_BIDI_CHARS.contains(&c) || c.is_control()),
                "unsanitized Bidi/control char leaked in {msg:?}"
            );
            assert_eq!(validate_single_language_copy(loc, &msg.replace("denied", "").replace("[31m", "")), Ok(()));
        }
    }

    let empty_dirty = "\u{202E}\u{200B}\n\t\x07";
    assert_eq!(
        format_set_default_error_toast(UiLocale::ZhCn, empty_dirty),
        "切换默认终端失败：未知错误"
    );
    assert_eq!(
        format_set_default_error_toast(UiLocale::EnUs, empty_dirty),
        "Failed setting default terminal: unknown error"
    );
    assert_eq!(
        format_test_launch_error_toast(UiLocale::ZhCn, empty_dirty),
        "测试启动失败：未知错误"
    );
    assert_eq!(
        format_test_launch_error_toast(UiLocale::EnUs, empty_dirty),
        "Failed launching test terminal: unknown error"
    );

    let long_err = "x".repeat(250);
    let capped_zh = format_set_default_error_toast(UiLocale::ZhCn, &long_err);
    assert!(capped_zh.ends_with('…'));
    assert!(capped_zh.chars().count() < 220);
}

#[test]
fn terminal_preview_title_omits_separator_when_sanitized_shell_is_empty() {
    assert_eq!(
        format_terminal_preview_title(Some(TerminalKind::Alacritty), Some("\u{202E}\u{200B}\n\t\x07")),
        "Alacritty"
    );
    assert_eq!(
        format_terminal_preview_title(None, Some("   \u{00A0}\u{3000}  ")),
        "Terminal"
    );
    let hostile_dir = format!("bin{}\u{202E}\x07", std::path::MAIN_SEPARATOR);
    assert_eq!(
        format_terminal_preview_title(Some(TerminalKind::Foot), Some(&hostile_dir)),
        "Foot"
    );
    let normal_shell = format!("bin{}zsh\u{202E}\n", std::path::MAIN_SEPARATOR);
    assert_eq!(
        format_terminal_preview_title(Some(TerminalKind::Kitty), Some(&normal_shell)),
        "Kitty — zsh"
    );
    assert_eq!(
        format_terminal_preview_title(Some(TerminalKind::Ghostty), None),
        "Ghostty — sh"
    );
}

#[test]
fn initial_preview_deco_label_matches_borderless_badge_copy() {
    assert_eq!(initial_preview_deco_label(UiLocale::ZhCn), "无边框");
    assert_eq!(initial_preview_deco_label(UiLocale::EnUs), "Borderless");
}
