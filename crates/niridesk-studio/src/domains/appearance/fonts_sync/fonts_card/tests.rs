//! Headless pure-Rust unit tests for `fonts_card::sanitize` (canonical 17 Bidi/C0/C1/Unicode
//! whitespace sanitization, scalar-safe truncation, finite font/cursor size clamps, single-language
//! display formatting, and read-only button gating).
//!
//! - **What this file owns**: Deterministic, display-free unit tests runnable without GTK init,
//!   without `env::set_var`, and without hardcoded host paths.
//! - **Explicitly does NOT own**: Interactive GTK signal tests or live Fontconfig probing.

use niridesk_design::{tr, validate_single_language_copy};
use niridesk_ipc::UiLocale;

use crate::domains::BadgeKind;
use crate::domains::sanitize::is_bidi_or_invisible_format;

use super::super::helpers::CURSOR_SIZE_PRESETS;
use super::sanitize::{
    CURSOR_SIZE_MAX_PX, CURSOR_SIZE_MIN_PX, FONT_SIZE_MAX_PT, FONT_SIZE_MIN_PT,
    MAX_DISPLAY_TEXT_CHARS, MAX_META_TEXT_CHARS, clamp_cursor_size_f64, clamp_cursor_size_px,
    clamp_font_size_f64, clamp_font_size_pt, effective_apply_sensitive, format_cursor_badge_text,
    format_discovery_summary, format_font_badge_text, format_icon_badge_text,
    format_icon_meta_text, format_nerd_badge_state, sanitize_display_text,
};

type ClampF64Case = (f64, u32, u32);
type NerdStateCase = (bool, bool, usize, BadgeKind);
type SummaryCounts = (usize, usize, usize, usize);
type CopyPair = (&'static str, &'static str);

const ALL_17_BIDI_CHARS: [char; 17] = [
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}', '\u{202B}',
    '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}',
    '\u{FEFF}',
];

const UNICODE_WHITESPACE_SAMPLES: [char; 14] = [
    ' ', '\t', '\n', '\u{000B}', '\u{000C}', '\r', '\u{0085}', '\u{00A0}', '\u{1680}', '\u{2003}',
    '\u{2028}', '\u{2029}', '\u{202F}', '\u{3000}',
];

const fn bidi_table_is_strictly_sorted() -> bool {
    let mut i = 1;
    while i < ALL_17_BIDI_CHARS.len() {
        if (ALL_17_BIDI_CHARS[i - 1] as u32) >= (ALL_17_BIDI_CHARS[i] as u32) {
            return false;
        }
        i += 1;
    }
    true
}

const fn presets_sorted_and_bounded() -> bool {
    let mut i = 0;
    while i < CURSOR_SIZE_PRESETS.len() {
        let sz = CURSOR_SIZE_PRESETS[i];
        if sz < CURSOR_SIZE_MIN_PX || sz > CURSOR_SIZE_MAX_PX {
            return false;
        }
        if i > 0 && CURSOR_SIZE_PRESETS[i - 1] >= sz {
            return false;
        }
        i += 1;
    }
    true
}

fn assert_no_control_or_bidi(text: &str) {
    assert!(
        !text
            .chars()
            .any(|ch| ch.is_control() || is_bidi_or_invisible_format(ch)),
        "leaked control or bidi character in {text:?}"
    );
}

fn assert_clean_single_language(loc: UiLocale, text: &str) {
    assert!(!text.is_empty(), "localized copy must not be empty ({loc:?})");
    assert_eq!(
        text,
        text.trim(),
        "localized copy has outer whitespace ({loc:?}): {text:?}"
    );
    assert_no_control_or_bidi(text);
    assert_eq!(
        validate_single_language_copy(loc, text),
        Ok(()),
        "single-language purity violation ({loc:?}): {text:?}"
    );
}

#[test]
fn fonts_card_constants_satisfy_compile_time_invariants() {
    const { assert!(FONT_SIZE_MIN_PT == 6) };
    const { assert!(FONT_SIZE_MAX_PT == 48) };
    const { assert!(FONT_SIZE_MIN_PT < FONT_SIZE_MAX_PT) };
    const { assert!(CURSOR_SIZE_MIN_PX == 16) };
    const { assert!(CURSOR_SIZE_MAX_PX == 96) };
    const { assert!(CURSOR_SIZE_MIN_PX < CURSOR_SIZE_MAX_PX) };
    const { assert!(MAX_DISPLAY_TEXT_CHARS == 96) };
    const { assert!(MAX_META_TEXT_CHARS == 160) };
    const { assert!(MAX_DISPLAY_TEXT_CHARS < MAX_META_TEXT_CHARS) };
    const { assert!(CURSOR_SIZE_PRESETS.len() == 4) };
    const { assert!(presets_sorted_and_bounded()) };
    const { assert!(ALL_17_BIDI_CHARS.len() == 17) };
    const { assert!(bidi_table_is_strictly_sorted()) };
    const { assert!(UiLocale::ALL.len() == 2) };
}

#[test]
fn sanitize_collapses_whitespace_before_control_and_strips_bidi() {
    let raw = "  Noto\tSans\r\nCJK\u{202E}SC\u{0007}\u{200B}\u{2066}Test\u{2069}\u{FEFF}  ";
    assert_eq!(sanitize_display_text(raw, 96), "Noto Sans CJKSCTest");
    assert_eq!(sanitize_display_text("\u{202E}\u{0000}\t\n", 96), "");
    assert_eq!(sanitize_display_text("abcdef", 0), "");
    assert_eq!(sanitize_display_text("abcdef", 1), "…");
    assert_eq!(sanitize_display_text("alpha beta gamma", 12), "alpha beta…");
}

#[test]
fn sanitize_strips_all_17_bidi_c0_c1_and_collapses_unicode_whitespace() {
    for ch in ALL_17_BIDI_CHARS {
        assert!(is_bidi_or_invisible_format(ch), "missing bidi {ch:?}");
        let input = format!("Noto{ch}Sans");
        assert_eq!(sanitize_display_text(&input, MAX_DISPLAY_TEXT_CHARS), "NotoSans");
    }

    for ws in UNICODE_WHITESPACE_SAMPLES {
        let input = format!("{ws}JetBrains{ws}{ws}Mono{ws}");
        assert_eq!(
            sanitize_display_text(&input, MAX_DISPLAY_TEXT_CHARS),
            "JetBrains Mono",
            "whitespace {ws:?} did not collapse cleanly"
        );
    }

    // All C0 (0x00..=0x1F), DEL (0x7F), and C1 (0x80..=0x9F).
    // Whitespace controls (\t, \n, VT, FF, \r, NEL 0x85) must separate tokens;
    // all remaining non-whitespace controls must be dropped without inserting spaces.
    for code in (0x00_u32..=0x1F).chain(std::iter::once(0x7F)).chain(0x80_u32..=0x9F) {
        let ch = char::from_u32(code).expect("valid C0/DEL/C1 scalar");
        let input = format!("Font{ch}Name");
        let expected = if ch.is_whitespace() {
            "Font Name"
        } else {
            "FontName"
        };
        assert_eq!(
            sanitize_display_text(&input, MAX_DISPLAY_TEXT_CHARS),
            expected,
            "control U+{code:04X} handled incorrectly"
        );
    }

    let mut invisible_only = String::new();
    invisible_only.extend(ALL_17_BIDI_CHARS);
    invisible_only.extend(UNICODE_WHITESPACE_SAMPLES);
    invisible_only.extend(['\u{0000}', '\u{0007}', '\u{001B}', '\u{007F}', '\u{009B}']);
    assert_eq!(sanitize_display_text(&invisible_only, MAX_META_TEXT_CHARS), "");
}

#[test]
fn sanitize_truncates_scalar_safely_at_display_and_meta_bounds() {
    assert_eq!(sanitize_display_text("", MAX_DISPLAY_TEXT_CHARS), "");
    assert_eq!(sanitize_display_text("x", 1), "x");
    assert_eq!(sanitize_display_text("xy", 1), "…");
    assert_eq!(sanitize_display_text("你好世界", 3), "你好…");
    assert_eq!(sanitize_display_text("🎨✨🔥🚀", 3), "🎨✨…");
    assert_eq!(sanitize_display_text("alpha beta", 7), "alpha…");
    assert_eq!(sanitize_display_text("alpha beta", 6), "alpha…");

    for cap in [MAX_DISPLAY_TEXT_CHARS, MAX_META_TEXT_CHARS] {
        let exact = "A".repeat(cap);
        assert_eq!(sanitize_display_text(&exact, cap), exact);

        let exact_with_noise = format!("\u{202E}  {exact}\u{0007}\u{200B}  ");
        assert_eq!(sanitize_display_text(&exact_with_noise, cap), exact);

        let over = "A".repeat(cap + 1);
        let cut = sanitize_display_text(&over, cap);
        assert_eq!(cut.chars().count(), cap);
        assert!(cut.ends_with('…'));

        let cjk_over = "字".repeat(cap + 25);
        let cjk_cut = sanitize_display_text(&cjk_over, cap);
        assert_eq!(cjk_cut.chars().count(), cap);
        assert!(cjk_cut.ends_with('…'));
        assert_no_control_or_bidi(&cjk_cut);

        let space_at_edge = format!("{} beta", "A".repeat(cap - 1));
        let edge_cut = sanitize_display_text(&space_at_edge, cap);
        assert!(edge_cut.chars().count() <= cap);
        assert!(edge_cut.ends_with('…'));
        assert!(!edge_cut.ends_with(" …"));
    }
}

#[test]
fn font_and_cursor_size_clamps_guard_non_finite_rounding_and_bounds() {
    for (raw, expected) in [
        (0, FONT_SIZE_MIN_PT),
        (FONT_SIZE_MIN_PT - 1, FONT_SIZE_MIN_PT),
        (FONT_SIZE_MIN_PT, FONT_SIZE_MIN_PT),
        (10, 10),
        (FONT_SIZE_MAX_PT, FONT_SIZE_MAX_PT),
        (FONT_SIZE_MAX_PT + 1, FONT_SIZE_MAX_PT),
        (999, FONT_SIZE_MAX_PT),
        (u32::MAX, FONT_SIZE_MAX_PT),
    ] {
        assert_eq!(clamp_font_size_pt(raw), expected, "font pt {raw}");
    }

    const FONT_F64_CASES: &[ClampF64Case] = &[
        (f64::NAN, 11, 11),
        (f64::NAN, 0, FONT_SIZE_MIN_PT),
        (f64::NAN, u32::MAX, FONT_SIZE_MAX_PT),
        (f64::INFINITY, 2, FONT_SIZE_MIN_PT),
        (f64::NEG_INFINITY, 100, FONT_SIZE_MAX_PT),
        (-0.0, 10, FONT_SIZE_MIN_PT),
        (f64::MIN_POSITIVE, 10, FONT_SIZE_MIN_PT),
        (-f64::MAX, 10, FONT_SIZE_MIN_PT),
        (f64::MAX, 10, FONT_SIZE_MAX_PT),
        (3.0, 10, FONT_SIZE_MIN_PT),
        (6.4, 10, 6),
        (6.5, 10, 7),
        (13.6, 10, 14),
        (47.5, 10, 48),
        (48.4, 10, 48),
        (72.0, 10, FONT_SIZE_MAX_PT),
    ];
    for &(raw, fallback, expected) in FONT_F64_CASES {
        assert_eq!(
            clamp_font_size_f64(raw, fallback),
            expected,
            "font f64 raw={raw} fallback={fallback}"
        );
    }

    for (raw, expected) in [
        (0, CURSOR_SIZE_MIN_PX),
        (CURSOR_SIZE_MIN_PX - 1, CURSOR_SIZE_MIN_PX),
        (CURSOR_SIZE_MIN_PX, CURSOR_SIZE_MIN_PX),
        (24, 24),
        (CURSOR_SIZE_MAX_PX, CURSOR_SIZE_MAX_PX),
        (CURSOR_SIZE_MAX_PX + 1, CURSOR_SIZE_MAX_PX),
        (256, CURSOR_SIZE_MAX_PX),
        (u32::MAX, CURSOR_SIZE_MAX_PX),
    ] {
        assert_eq!(clamp_cursor_size_px(raw), expected, "cursor px {raw}");
    }

    const CURSOR_F64_CASES: &[ClampF64Case] = &[
        (f64::NAN, 24, 24),
        (f64::NAN, 0, CURSOR_SIZE_MIN_PX),
        (f64::NAN, u32::MAX, CURSOR_SIZE_MAX_PX),
        (f64::INFINITY, 4, CURSOR_SIZE_MIN_PX),
        (f64::NEG_INFINITY, 200, CURSOR_SIZE_MAX_PX),
        (-0.0, 24, CURSOR_SIZE_MIN_PX),
        (f64::MIN_POSITIVE, 24, CURSOR_SIZE_MIN_PX),
        (-f64::MAX, 24, CURSOR_SIZE_MIN_PX),
        (f64::MAX, 24, CURSOR_SIZE_MAX_PX),
        (8.0, 24, CURSOR_SIZE_MIN_PX),
        (16.4, 24, 16),
        (16.5, 24, 17),
        (31.7, 24, 32),
        (95.5, 24, 96),
        (96.4, 24, 96),
        (128.0, 24, CURSOR_SIZE_MAX_PX),
    ];
    for &(raw, fallback, expected) in CURSOR_F64_CASES {
        assert_eq!(
            clamp_cursor_size_f64(raw, fallback),
            expected,
            "cursor f64 raw={raw} fallback={fallback}"
        );
    }
}

#[test]
fn badge_and_meta_formatters_sanitize_truncate_and_clamp() {
    assert_eq!(
        format_font_badge_text("\u{202E}\u{0000}", 12, UiLocale::ZhCn),
        "未设置"
    );
    assert_eq!(format_font_badge_text("", 12, UiLocale::EnUs), "Unset");
    assert_eq!(
        format_font_badge_text("JetBrains\nMono\u{202E}", 100, UiLocale::EnUs),
        "JetBrains Mono 48"
    );
    assert_eq!(
        format_font_badge_text("Noto Sans", 0, UiLocale::EnUs),
        "Noto Sans 6"
    );
    let long_family = "F".repeat(MAX_DISPLAY_TEXT_CHARS + 30);
    let long_font_badge = format_font_badge_text(&long_family, 14, UiLocale::EnUs);
    assert!(long_font_badge.ends_with("… 14"));
    assert_no_control_or_bidi(&long_font_badge);

    assert_eq!(format_icon_badge_text("", UiLocale::ZhCn), "未设置");
    assert_eq!(format_icon_badge_text("  ", UiLocale::EnUs), "Unset");
    assert_eq!(
        format_icon_badge_text("Papirus\tDark\u{200F}", UiLocale::EnUs),
        "Papirus Dark"
    );
    let long_icon = format_icon_badge_text(&"I".repeat(MAX_DISPLAY_TEXT_CHARS + 20), UiLocale::EnUs);
    assert_eq!(long_icon.chars().count(), MAX_DISPLAY_TEXT_CHARS);
    assert!(long_icon.ends_with('…'));

    assert_eq!(
        format_icon_meta_text(Some("Clean\nIcons\u{202E}"), "icons/Papirus"),
        "Clean Icons (icons/Papirus)"
    );
    assert_eq!(
        format_icon_meta_text(Some("   \u{200B}"), "icons/Adwaita"),
        "icons/Adwaita"
    );
    assert_eq!(
        format_icon_meta_text(Some("Only\tComment\u{2066}"), " \u{202E}\x07 "),
        "Only Comment"
    );
    assert_eq!(format_icon_meta_text(None, ""), "XDG");
    assert_eq!(format_icon_meta_text(Some("\u{FEFF}\n"), "\t\u{200D}"), "XDG");

    let long_comment = "C".repeat(MAX_META_TEXT_CHARS + 20);
    let long_path = format!("icons/{}", "p".repeat(MAX_META_TEXT_CHARS + 20));
    let combined_meta = format_icon_meta_text(Some(&long_comment), &long_path);
    assert!(combined_meta.chars().count() <= MAX_META_TEXT_CHARS);
    assert!(combined_meta.ends_with('…'));
    assert_no_control_or_bidi(&combined_meta);

    assert_eq!(format_cursor_badge_text("", 8), "16px");
    assert_eq!(format_cursor_badge_text("\u{202E}\t", 200), "96px");
    assert_eq!(
        format_cursor_badge_text("Bibata\u{202D}-Modern", 120),
        "Bibata-Modern · 96px"
    );
    let long_cursor = format_cursor_badge_text(&"B".repeat(MAX_DISPLAY_TEXT_CHARS + 15), 24);
    assert!(long_cursor.ends_with("… · 24px"));
    assert_no_control_or_bidi(&long_cursor);
}

#[test]
fn nerd_badge_summary_and_read_only_gate_cover_all_branches_and_bounds() {
    const NERD_CASES: &[NerdStateCase] = &[
        (false, false, 0, BadgeKind::Warn),
        (false, true, 5, BadgeKind::Warn),
        (true, true, 0, BadgeKind::Ok),
        (true, true, 1, BadgeKind::Ok),
        (true, true, 3, BadgeKind::Ok),
        (true, false, 0, BadgeKind::Neutral),
        (true, false, 99, BadgeKind::Neutral),
    ];
    for &(fc_avail, has_nerd, count, expected_kind) in NERD_CASES {
        for loc in UiLocale::ALL {
            let (kind, text) = format_nerd_badge_state(fc_avail, has_nerd, count, loc);
            assert_eq!(kind, expected_kind);
            if fc_avail && has_nerd {
                assert!(text.contains(&count.to_string()), "missing count in {text:?}");
            }
            assert_clean_single_language(loc, &text);
        }
    }

    const SUMMARY_CASES: &[SummaryCounts] = &[
        (0, 0, 0, 0),
        (1, 1, 1, 1),
        (12, 4, 3, 2),
        (999, 500, 120, 45),
    ];
    for &(ui, mono, icon, cursor) in SUMMARY_CASES {
        for loc in UiLocale::ALL {
            let summary = format_discovery_summary(ui, mono, icon, cursor, loc);
            for n in [ui, mono, icon, cursor] {
                assert!(summary.contains(&n.to_string()), "missing {n} in {summary:?}");
            }
            assert_clean_single_language(loc, &summary);
        }
    }

    assert!(!effective_apply_sensitive(true, 0));
    assert!(!effective_apply_sensitive(true, 1));
    assert!(!effective_apply_sensitive(true, usize::MAX));
    assert!(!effective_apply_sensitive(false, 0));
    assert!(effective_apply_sensitive(false, 1));
    assert!(effective_apply_sensitive(false, usize::MAX));
}

#[test]
fn fonts_card_static_copy_and_fallbacks_pass_single_language_purity() {
    const STATIC_COPY: &[CopyPair] = &[
        ("系统字体、图标与指针主题", "System Fonts, Icons & Cursor Theme"),
        (
            "动态枚举本机 Fontconfig 字体族、XDG 图标包与鼠标指针主题，同步写入 GTK3/GTK4 settings.ini、gsettings 与 Niri input.kdl。",
            "Enumerate installed Fontconfig fonts, XDG icon packs, and cursor themes; synchronize safely to GTK3/GTK4 settings.ini, gsettings, and Niri input.kdl.",
        ),
        ("只读预览模式", "Read-only preview"),
        ("探测中…", "Probing…"),
        ("刷新探测", "Refresh"),
        ("正在探测系统字体与主题目录…", "Scanning installed fonts, icon packs, and cursor themes..."),
        ("字体排版", "Typography"),
        ("系统界面字体", "UI Interface Font"),
        ("设置 GTK3/GTK4 界面基准字号 (6–48pt)", "Set GTK3/GTK4 UI font size (6–48 pt)"),
        ("应用界面字体", "Apply UI Font"),
        ("等宽与终端字体", "Monospace & Terminal Font"),
        ("设置桌面等宽字体字号 (6–48pt)", "Set system monospace font size (6–48 pt)"),
        ("应用等宽字体", "Apply Monospace Font"),
        ("图标与指针", "Icons & Cursor"),
        ("XDG 图标主题", "XDG Icon Theme"),
        ("应用图标主题", "Apply Icon Theme"),
        ("鼠标指针主题与大小", "Cursor Theme & Size"),
        ("应用指针主题", "Apply Cursor Theme"),
        ("指针尺寸：", "Cursor Size:"),
        (
            "设置指针像素大小 (16–96px)，同步写入 Niri input.kdl",
            "Set cursor pixel size (16–96 px) synced to Niri input.kdl",
        ),
        (
            "未检测到 fc-list 命令，已保留现有配置文件字体设置。",
            "fc-list is not installed; existing config font values are preserved.",
        ),
        ("未检测到可用字体", "No fonts detected"),
        ("未检测到等宽字体", "No monospace fonts"),
        ("未检测到图标主题", "No icon themes"),
        ("未检测到指针主题", "No cursor themes"),
    ];

    for &(zh, en) in STATIC_COPY {
        assert_clean_single_language(UiLocale::ZhCn, tr(UiLocale::ZhCn, zh, en));
        assert_clean_single_language(UiLocale::EnUs, tr(UiLocale::EnUs, zh, en));
    }

    for loc in UiLocale::ALL {
        assert_clean_single_language(loc, &format_font_badge_text("", 12, loc));
        assert_clean_single_language(loc, &format_icon_badge_text("", loc));
    }
}

#[test]
fn sanitize_handles_combining_marks_zwj_and_leading_trailing_noise() {
    // Combining acute accent is preserved (visible graphic mark), while ZWJ (U+200D) is stripped.
    assert_eq!(sanitize_display_text("Cafe\u{0301}", 32), "Cafe\u{0301}");
    assert_eq!(
        sanitize_display_text("👩\u{200D}💻", 32),
        "👩💻"
    );
    // Leading/trailing mixed Unicode whitespace + Bidi around a single scalar.
    assert_eq!(
        sanitize_display_text("\u{3000}\u{202E}\u{00A0}A\u{2069}\u{FEFF}\t", 1),
        "A"
    );
    // Ellipsis already present in input does not break truncation cap.
    let repeated_ellipsis = "…".repeat(MAX_DISPLAY_TEXT_CHARS + 10);
    let cut = sanitize_display_text(&repeated_ellipsis, MAX_DISPLAY_TEXT_CHARS);
    assert_eq!(cut.chars().count(), MAX_DISPLAY_TEXT_CHARS);
    assert!(cut.ends_with('…'));
}

#[test]
fn clamp_f64_handles_subnormal_negative_nan_and_half_ties() {
    let subnormal = f64::from_bits(1);
    let neg_nan = -f64::NAN;

    assert_eq!(clamp_font_size_f64(subnormal, 12), FONT_SIZE_MIN_PT);
    assert_eq!(clamp_font_size_f64(neg_nan, 12), 12);
    assert_eq!(clamp_font_size_f64(neg_nan, 0), FONT_SIZE_MIN_PT);
    assert_eq!(clamp_font_size_f64(neg_nan, 999), FONT_SIZE_MAX_PT);
    assert_eq!(clamp_font_size_f64(5.49, 12), FONT_SIZE_MIN_PT);
    assert_eq!(clamp_font_size_f64(5.5, 12), FONT_SIZE_MIN_PT);
    assert_eq!(clamp_font_size_f64(48.49, 12), FONT_SIZE_MAX_PT);
    assert_eq!(clamp_font_size_f64(48.5, 12), FONT_SIZE_MAX_PT);

    assert_eq!(clamp_cursor_size_f64(subnormal, 24), CURSOR_SIZE_MIN_PX);
    assert_eq!(clamp_cursor_size_f64(neg_nan, 24), 24);
    assert_eq!(clamp_cursor_size_f64(neg_nan, 1), CURSOR_SIZE_MIN_PX);
    assert_eq!(clamp_cursor_size_f64(neg_nan, 512), CURSOR_SIZE_MAX_PX);
    assert_eq!(clamp_cursor_size_f64(15.49, 24), CURSOR_SIZE_MIN_PX);
    assert_eq!(clamp_cursor_size_f64(15.5, 24), CURSOR_SIZE_MIN_PX);
    assert_eq!(clamp_cursor_size_f64(96.49, 24), CURSOR_SIZE_MAX_PX);
    assert_eq!(clamp_cursor_size_f64(96.5, 24), CURSOR_SIZE_MAX_PX);
}

#[test]
fn badge_and_meta_formatters_strip_ansi_esc_and_preserve_cjk_names() {
    assert_eq!(
        format_font_badge_text("\x1b[31m思源黑体\x1b[0m", 11, UiLocale::ZhCn),
        "[31m思源黑体[0m 11"
    );
    assert_eq!(
        format_icon_badge_text("\x1b[1mPapirus\u{202E}\x07", UiLocale::EnUs),
        "[1mPapirus"
    );
    assert_eq!(
        format_icon_meta_text(Some("\x00\x1b\u{2066}\u{2069}"), "icons/霞鹜文楷"),
        "icons/霞鹜文楷"
    );
    assert_eq!(
        format_cursor_badge_text("Bibata\u{200B}\x1b[0m", 32),
        "Bibata[0m · 32px"
    );
    for out in [
        format_font_badge_text("\x1b[31m思源黑体\x1b[0m", 11, UiLocale::ZhCn),
        format_icon_badge_text("\x1b[1mPapirus\u{202E}\x07", UiLocale::EnUs),
        format_icon_meta_text(Some("\x00\x1b\u{2066}\u{2069}"), "icons/霞鹜文楷"),
        format_cursor_badge_text("Bibata\u{200B}\x1b[0m", 32),
    ] {
        assert_no_control_or_bidi(&out);
    }
}
