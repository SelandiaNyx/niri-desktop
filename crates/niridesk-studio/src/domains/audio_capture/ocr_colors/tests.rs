//! Pure-Rust unit tests for Domain 4 sub-tab `"ocr-colors"` copy purity, layout/cap invariants,
//! and untrusted display-text sanitization.
//!
//! - **What this file owns**:
//!   - Compile-time (`const _: ()`) bounds checks on error/HEX/RGB caps and swatch grid geometry.
//!   - Single-language copy checks across all 8 OCR engine badge states, engine tooltips, swatch
//!     counter badges, and picker cancel errors.
//!   - Exhaustive edge-case tests proving [`sanitize_ocr_display_text`], [`format_ocr_error`], and
//!     [`format_pick_color_error`] strip all 17 canonical Bidi/invisible format characters and all
//!     65 C0/DEL/C1 controls, collapse Unicode whitespace before control filtering, and truncate
//!     CJK/emoji/oversized inputs cleanly by Unicode scalar value.
//! - **Does NOT own**: Live GTK/Wayland/IPC integration tests or production code changes.
//! - **Isolation**: Zero GTK display requirement, zero filesystem I/O, zero `env::set_var`.

use niridesk_ipc::UiLocale;
use niridesk_sys::text_sanitize::is_bidi_or_invisible_format;

use super::copy_and_sanitize::{
    MAX_ERROR_CHARS, MAX_HEX_CHARS, MAX_RGB_CSS_CHARS, PickColorErr, format_ocr_engine_badge,
    format_ocr_error, format_pick_color_error, format_swatch_count_badge, ocr_engine_tooltip,
    sanitize_ocr_display_text,
};
use super::swatch_detail::{
    OCR_COLUMN_MIN_WIDTH, OCR_TEXT_MIN_HEIGHT, SWATCH_CHIP_PX, SWATCH_GRID_MAX_COLS,
    SWATCH_GRID_MIN_COLS, SWATCH_WELL_PX,
};
use super::{SWATCH_RING_CAPACITY, format_clamped_swatch_count_badge};
use crate::domains::BadgeKind;

type DesignLocale = niridesk_design::UiLocale;
type BadgeMatrixRow = (bool, bool, bool, BadgeKind, &'static str, &'static str);
type SanitizeCase = (&'static str, usize, &'static str);

/// Canonical 17 Unicode Bidi override/isolate/mark and invisible format code points.
const ALL_17_BIDI_CHARS: [char; 17] = [
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}', '\u{202B}',
    '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}',
    '\u{FEFF}',
];

/// Canonical 18 non-control, non-ASCII Unicode `White_Space` code points.
const ALL_18_NON_CONTROL_NON_ASCII_WS: [char; 18] = [
    '\u{00A0}', '\u{1680}', '\u{2000}', '\u{2001}', '\u{2002}', '\u{2003}', '\u{2004}', '\u{2005}',
    '\u{2006}', '\u{2007}', '\u{2008}', '\u{2009}', '\u{200A}', '\u{2028}', '\u{2029}', '\u{202F}',
    '\u{205F}', '\u{3000}',
];

const _: () = {
    assert!(MAX_HEX_CHARS >= 9); // fits `#RRGGBBAA`
    assert!(MAX_RGB_CSS_CHARS >= 22); // fits `rgba(255,255,255,1.0)`
    assert!(MAX_ERROR_CHARS >= MAX_RGB_CSS_CHARS);
    assert!(MAX_ERROR_CHARS == 240);
    assert!(SWATCH_CHIP_PX > 0 && SWATCH_CHIP_PX < SWATCH_WELL_PX);
    assert!(SWATCH_GRID_MIN_COLS > 0 && SWATCH_GRID_MIN_COLS < SWATCH_GRID_MAX_COLS);
    assert!((SWATCH_RING_CAPACITY as u32).is_multiple_of(SWATCH_GRID_MIN_COLS));
    assert!((SWATCH_RING_CAPACITY as u32).is_multiple_of(SWATCH_GRID_MAX_COLS));
    assert!(OCR_COLUMN_MIN_WIDTH >= 300);
    assert!(OCR_TEXT_MIN_HEIGHT >= 120);
    assert!(ALL_17_BIDI_CHARS.len() == 17);
    assert!(ALL_18_NON_CONTROL_NON_ASCII_WS.len() == 18);
};

fn to_design_locale(loc: UiLocale) -> DesignLocale {
    match loc {
        UiLocale::ZhCn => DesignLocale::ZhCn,
        UiLocale::EnUs => DesignLocale::EnUs,
    }
}

#[test]
fn const_invariants_and_canonical_bidi_table_match_predicate() {
    const {
        assert!(MAX_HEX_CHARS == 32);
        assert!(MAX_RGB_CSS_CHARS == 64);
        assert!(SWATCH_WELL_PX == 32);
        assert!(SWATCH_CHIP_PX == 18);
        assert!(SWATCH_GRID_MIN_COLS == 6);
        assert!(SWATCH_GRID_MAX_COLS == 12);
    }

    for pair in ALL_17_BIDI_CHARS.windows(2) {
        assert!(pair[0] < pair[1], "bidi table must be strictly sorted");
    }
    for ch in ALL_17_BIDI_CHARS {
        assert!(
            is_bidi_or_invisible_format(ch),
            "canonical bidi char missing from predicate: {ch:?}"
        );
    }
    for safe in [
        'a', ' ', '\n', '\r', '\t', '…', '中', '🦀', '\x00', '\x7F', '\u{0085}', '\u{061B}',
        '\u{061D}', '\u{200A}', '\u{2010}', '\u{2029}', '\u{202F}', '\u{205F}', '\u{2061}',
        '\u{2065}', '\u{206A}', '\u{FEFE}', '\u{FFFD}',
    ] {
        assert!(
            !is_bidi_or_invisible_format(safe),
            "non-bidi char falsely flagged by predicate: {safe:?}"
        );
    }
    for pair in ALL_18_NON_CONTROL_NON_ASCII_WS.windows(2) {
        assert!(
            pair[0] < pair[1],
            "non-ASCII whitespace table must be strictly sorted"
        );
    }
    for ws in ALL_18_NON_CONTROL_NON_ASCII_WS {
        assert!(ws.is_whitespace(), "expected whitespace: {ws:?}");
        assert!(!ws.is_ascii(), "expected non-ASCII: {ws:?}");
        assert!(!ws.is_control(), "expected non-control: {ws:?}");
        assert!(
            !is_bidi_or_invisible_format(ws),
            "whitespace falsely flagged as bidi: {ws:?}"
        );
    }
}

#[test]
fn ocr_engine_badge_matrix_covers_all_eight_states_and_locale_purity() {
    const MATRIX: [BadgeMatrixRow; 8] = [
        (
            true,
            true,
            true,
            BadgeKind::Ok,
            "原生中英双语就绪",
            "Native ZH+EN Ready",
        ),
        (
            true,
            false,
            true,
            BadgeKind::Ok,
            "原生中英双语就绪",
            "Native ZH+EN Ready",
        ),
        (
            true,
            true,
            false,
            BadgeKind::Ok,
            "原生英文识字就绪",
            "Native EN Ready",
        ),
        (
            true,
            false,
            false,
            BadgeKind::Ok,
            "niridesk-capture OCR 就绪",
            "niridesk-capture OCR Ready",
        ),
        (
            false,
            true,
            true,
            BadgeKind::Ok,
            "中英双语包已就绪",
            "Chinese + English Ready",
        ),
        (
            false,
            false,
            true,
            BadgeKind::Ok,
            "中英双语包已就绪",
            "Chinese + English Ready",
        ),
        (
            false,
            true,
            false,
            BadgeKind::Accent,
            "英文识别包已就绪",
            "English Pack Ready",
        ),
        (
            false,
            false,
            false,
            BadgeKind::Warn,
            "未安装 OCR 语言包",
            "OCR Language Pack Missing",
        ),
    ];

    for (native, tess, chi, want_kind, want_zh, want_en) in MATRIX {
        let (zh_kind, zh_txt) = format_ocr_engine_badge(native, tess, chi, UiLocale::ZhCn);
        assert_eq!(zh_kind, want_kind);
        assert_eq!(zh_txt, want_zh);
        assert_eq!(
            niridesk_design::validate_single_language_copy(DesignLocale::ZhCn, zh_txt),
            Ok(())
        );

        let (en_kind, en_txt) = format_ocr_engine_badge(native, tess, chi, UiLocale::EnUs);
        assert_eq!(en_kind, want_kind);
        assert_eq!(en_txt, want_en);
        assert_eq!(
            niridesk_design::validate_single_language_copy(DesignLocale::EnUs, en_txt),
            Ok(())
        );
    }
}

#[test]
fn ocr_tooltip_swatch_badges_and_cancel_error_obey_single_language_copy() {
    for loc in [UiLocale::ZhCn, UiLocale::EnUs] {
        let d_loc = to_design_locale(loc);

        for native in [true, false] {
            let tip = ocr_engine_tooltip(native, loc);
            assert_eq!(
                niridesk_design::validate_single_language_copy(d_loc, tip),
                Ok(())
            );
            let expected_engine = if native {
                "niridesk-capture"
            } else {
                "tesseract"
            };
            assert!(tip.contains(expected_engine));
        }

        // Raw formatter reflects its input; production callers (`mod.rs` via
        // `format_clamped_swatch_count_badge`, and `wiring.rs`) clamp to `SWATCH_RING_CAPACITY`.
        for n in [0, 1, 5, SWATCH_RING_CAPACITY, 25, usize::MAX] {
            let stxt = format_swatch_count_badge(n, loc);
            assert_eq!(
                niridesk_design::validate_single_language_copy(d_loc, &stxt),
                Ok(())
            );
            assert!(stxt.contains(&n.to_string()));
            assert!(stxt.contains("/ 24"));

            let clamped = format_clamped_swatch_count_badge(n, loc);
            assert_eq!(
                niridesk_design::validate_single_language_copy(d_loc, &clamped),
                Ok(())
            );
            assert_eq!(
                clamped,
                format_swatch_count_badge(n.min(SWATCH_RING_CAPACITY), loc)
            );
        }

        let cancelled = format_pick_color_error(&PickColorErr::Cancelled, loc);
        assert_eq!(
            niridesk_design::validate_single_language_copy(d_loc, &cancelled),
            Ok(())
        );
    }

    assert_eq!(
        format_swatch_count_badge(0, UiLocale::ZhCn),
        "已存 0 / 24 色"
    );
    assert_eq!(
        format_swatch_count_badge(24, UiLocale::EnUs),
        "24 / 24 Swatches"
    );
    assert_eq!(
        format_clamped_swatch_count_badge(25, UiLocale::ZhCn),
        "已存 24 / 24 色"
    );
    assert_eq!(
        format_clamped_swatch_count_badge(usize::MAX, UiLocale::EnUs),
        "24 / 24 Swatches"
    );
    assert_eq!(
        format_pick_color_error(&PickColorErr::Cancelled, UiLocale::ZhCn),
        "已取消屏幕取色。"
    );
    assert_eq!(
        format_pick_color_error(&PickColorErr::Cancelled, UiLocale::EnUs),
        "Color pick cancelled."
    );
}

#[test]
fn sanitize_ocr_display_text_strips_all_17_canonical_bidi_chars() {
    let mut combined = String::from("  ");
    for ch in ALL_17_BIDI_CHARS {
        let embedded = format!("#A1{ch}B2C3");
        assert_eq!(
            sanitize_ocr_display_text(&embedded, MAX_HEX_CHARS),
            "#A1B2C3",
            "bidi char {ch:?} leaked"
        );
        assert_eq!(
            sanitize_ocr_display_text(&ch.to_string(), MAX_HEX_CHARS),
            "",
            "standalone bidi char {ch:?} leaked"
        );
        combined.push(ch);
    }
    combined.push_str("rgb(12,");
    combined.extend(ALL_17_BIDI_CHARS);
    combined.push_str(" 34, 56)");
    assert_eq!(
        sanitize_ocr_display_text(&combined, MAX_RGB_CSS_CHARS),
        "rgb(12, 34, 56)"
    );
}

#[test]
fn sanitize_ocr_display_text_handles_all_controls_and_unicode_whitespace() {
    let controls = ('\u{0000}'..='\u{001F}')
        .chain(std::iter::once('\u{007F}'))
        .chain('\u{0080}'..='\u{009F}');
    let mut invisible_only = String::new();
    invisible_only.extend(ALL_17_BIDI_CHARS);
    invisible_only.extend(ALL_18_NON_CONTROL_NON_ASCII_WS);
    let mut count = 0_usize;
    for ch in controls {
        count += 1;
        invisible_only.push(ch);
        let sample = format!("tok{ch}end");
        let expected = if matches!(ch, '\t' | '\n' | '\u{000B}' | '\u{000C}' | '\r' | '\u{0085}') {
            "tok end"
        } else {
            "tokend"
        };
        assert_eq!(
            sanitize_ocr_display_text(&sample, 32),
            expected,
            "control char {ch:?} handled incorrectly"
        );
    }
    assert_eq!(count, 65);

    for ws in ALL_18_NON_CONTROL_NON_ASCII_WS {
        let sample = format!("{ws}#1A{ws}{ws}2B{ws}");
        assert_eq!(
            sanitize_ocr_display_text(&sample, 32),
            "#1A 2B",
            "non-ASCII whitespace {ws:?} did not collapse cleanly"
        );
    }

    assert_eq!(sanitize_ocr_display_text(&invisible_only, 64), "");
    let hostile = format!("{invisible_only}tok{invisible_only}end{invisible_only}");
    let once = sanitize_ocr_display_text(&hostile, 64);
    assert_eq!(once, "tok end");
    assert_eq!(sanitize_ocr_display_text(&once, 64), once);

    let ws_raw = "\u{00A0}\u{2003}#1A\u{2028}2B\u{2029}3C\u{3000}\r\n\t\u{0085}rgba(1, 2, 3, 0.5)\u{000B}\u{000C}\x1B[31m\x7F";
    assert_eq!(
        sanitize_ocr_display_text(ws_raw, 64),
        "#1A 2B 3C rgba(1, 2, 3, 0.5) [31m"
    );
    assert_eq!(sanitize_ocr_display_text("#A1B2C3", MAX_HEX_CHARS), "#A1B2C3");
    assert_eq!(
        sanitize_ocr_display_text("rgba(255, 128, 0, 0.5)", MAX_RGB_CSS_CHARS),
        "rgba(255, 128, 0, 0.5)"
    );
}

#[test]
fn sanitize_ocr_display_text_truncates_cjk_emoji_and_boundaries() {
    const CASES: [SanitizeCase; 16] = [
        ("", 16, ""),
        ("   \t\r\n\u{00A0}\u{3000}\x00\x7F\u{202E}\u{FEFF} ", 16, ""),
        ("abc", 0, ""),
        ("a", 1, "a"),
        ("ab", 1, "…"),
        ("🦀", 1, "🦀"),
        ("🦀a", 1, "…"),
        ("a b", 2, "a…"),
        ("alpha beta", 7, "alpha…"),
        ("alpha beta", 6, "alpha…"),
        ("alpha beta", 10, "alpha beta"),
        ("你好世界", 4, "你好世界"),
        ("你好世界测试", 4, "你好世…"),
        ("识别 文本🦀!", 6, "识别 文本…"),
        ("识别\u{200B}文本", 4, "识别文本"),
        ("alpha \x07", 5, "alpha"),
    ];
    for (input, cap, want) in CASES {
        let got = sanitize_ocr_display_text(input, cap);
        assert_eq!(got, want, "input={input:?} cap={cap}");
        assert!(got.chars().count() <= cap);
    }

    let hex_over = format!("#{}", "F".repeat(MAX_HEX_CHARS + 20));
    let hex_clean = sanitize_ocr_display_text(&hex_over, MAX_HEX_CHARS);
    assert_eq!(hex_clean.chars().count(), MAX_HEX_CHARS);
    assert!(hex_clean.ends_with('…'));

    let rgb_over = format!("rgb({})", "1,".repeat(MAX_RGB_CSS_CHARS));
    let rgb_clean = sanitize_ocr_display_text(&rgb_over, MAX_RGB_CSS_CHARS);
    assert_eq!(rgb_clean.chars().count(), MAX_RGB_CSS_CHARS);
    assert!(rgb_clean.ends_with('…'));
}

#[test]
fn pick_color_failed_error_sanitizes_all_bidi_controls_and_cjk_overflow() {
    let mut payload = String::from("  dbus");
    payload.extend(ALL_17_BIDI_CHARS);
    payload.push_str("\0\r\n\t\u{000B}\u{000C}\u{0085}\u{00A0}错误 ");
    payload.push_str("\x1B[1m");
    payload.push_str(&"色".repeat(MAX_ERROR_CHARS + 40));
    let err = PickColorErr::Failed(payload);

    for (loc, prefix) in [
        (UiLocale::ZhCn, "屏幕取色失败："),
        (UiLocale::EnUs, "Color pick failed: "),
    ] {
        let formatted = format_pick_color_error(&err, loc);
        let body = formatted
            .strip_prefix(prefix)
            .expect("localized prefix must match");
        assert!(body.starts_with("dbus 错误 [1m色色色"));
        assert!(body.ends_with('…'));
        assert!(!body.ends_with(" …"));
        assert_eq!(body.chars().count(), MAX_ERROR_CHARS);
        assert!(
            body.chars()
                .all(|c| !c.is_control() && !is_bidi_or_invisible_format(c))
        );
    }

    // Invisible-only failure payload collapses to empty body after the localized prefix.
    let empty_err = PickColorErr::Failed("\u{202E}\u{2066}\x00\r\n\t ".to_string());
    for (loc, want) in [
        (UiLocale::ZhCn, "屏幕取色失败："),
        (UiLocale::EnUs, "Color pick failed: "),
    ] {
        let formatted = format_pick_color_error(&empty_err, loc);
        assert_eq!(formatted, want);
        assert_eq!(
            niridesk_design::validate_single_language_copy(to_design_locale(loc), formatted.trim()),
            Ok(())
        );
    }

    // Exact cap followed by trailing WS/bidi/controls must not truncate; space crossing cap trims.
    let exact = "色".repeat(MAX_ERROR_CHARS);
    let exact_tail = PickColorErr::Failed(format!("{exact}  \u{3000}\u{202E}\x07"));
    assert_eq!(
        format_pick_color_error(&exact_tail, UiLocale::EnUs)
            .strip_prefix("Color pick failed: "),
        Some(exact.as_str())
    );
    let cross_space = PickColorErr::Failed(format!("{}  \u{2003}x", "色".repeat(MAX_ERROR_CHARS - 1)));
    let cross_out = format_pick_color_error(&cross_space, UiLocale::ZhCn);
    let cross_body = cross_out.strip_prefix("屏幕取色失败：").expect("zh prefix");
    assert_eq!(cross_body.chars().count(), MAX_ERROR_CHARS);
    assert!(cross_body.ends_with('…'));
    assert!(!cross_body.ends_with(" …"));
}

#[test]
fn format_ocr_error_sanitizes_all_bidi_controls_cjk_and_exact_boundary() {
    let exact = "识".repeat(MAX_ERROR_CHARS);
    let exact_zh = format_ocr_error(&exact, UiLocale::ZhCn);
    assert_eq!(
        exact_zh.strip_prefix("屏幕识字未完成："),
        Some(exact.as_str())
    );
    let exact_en = format_ocr_error(&exact, UiLocale::EnUs);
    assert_eq!(
        exact_en.strip_prefix("Screen OCR failed: "),
        Some(exact.as_str())
    );

    let mut hostile = String::from("\u{202E}tess");
    hostile.extend(ALL_17_BIDI_CHARS);
    hostile.push_str("\x00\x07\x1B\x7F\u{0085}\u{3000}失败\r\n");
    hostile.push_str(&"字".repeat(MAX_ERROR_CHARS));
    for (loc, prefix) in [
        (UiLocale::ZhCn, "屏幕识字未完成："),
        (UiLocale::EnUs, "Screen OCR failed: "),
    ] {
        let formatted = format_ocr_error(&hostile, loc);
        let body = formatted
            .strip_prefix(prefix)
            .expect("localized OCR error prefix must match");
        assert!(body.starts_with("tess 失败 字字"));
        assert!(body.ends_with('…'));
        assert_eq!(body.chars().count(), MAX_ERROR_CHARS);
        assert!(
            body.chars()
                .all(|c| !c.is_control() && !is_bidi_or_invisible_format(c))
        );
    }

    for (loc, want) in [
        (UiLocale::ZhCn, "屏幕识字未完成："),
        (UiLocale::EnUs, "Screen OCR failed: "),
    ] {
        let formatted = format_ocr_error(" \u{200B}\u{FEFF}\x00\n ", loc);
        assert_eq!(formatted, want);
        assert_eq!(
            niridesk_design::validate_single_language_copy(to_design_locale(loc), formatted.trim()),
            Ok(())
        );
    }

    // Trailing WS/bidi/controls after exact cap must not truncate; all 18 WS collapse before controls.
    let exact_tail = format_ocr_error(&format!("{exact} \u{3000}\u{2066}\x00"), UiLocale::EnUs);
    assert_eq!(
        exact_tail.strip_prefix("Screen OCR failed: "),
        Some(exact.as_str())
    );
    for ws in ALL_18_NON_CONTROL_NON_ASCII_WS {
        let msg = format_ocr_error(&format!("ocr{ws}\x00err"), UiLocale::EnUs);
        assert_eq!(msg, "Screen OCR failed: ocr err", "ws={ws:?}");
    }
}
