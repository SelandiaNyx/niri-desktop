//! Unit tests for pure formatting and sanitization helpers inside `preview_items_media`.
//!
//! ## What This Module Owns
//! - Deterministic, display-free pure-Rust tests covering compile-time invariants, canonical
//!   17-character Unicode Bidi/invisible-format stripping, exhaustive C0/DEL/C1 control filtering,
//!   localized window position/info formatting (including hostile `app_id` fallback & boundaries),
//!   clipboard metadata headers with byte-unit transitions, line-count stats formatting, bounded
//!   CJK/emoji code-preview truncation, and single-language copy purity.
//!
//! ## What This Module Does NOT Own
//! - Interactive GTK widget tests (covered in `surfaces/omniray/tests.rs`).
//! - Clipboard transform/OCR tests (covered in `surfaces/omniray/clipboard_ops/tests.rs`).
//! - Zero hardcoded host paths, zero `env::set_var`, and zero GTK display requirements.

use niridesk_design::{tr, validate_single_language_copy};
use niridesk_ipc::UiLocale;
use niridesk_sys::{NiriWindow, NiriWindowLayout};

use super::super::super::sanitize::is_bidi_format_char;
use super::super::listbox_and_icons::MAX_CODE_PREVIEW_CHARS;
use super::app_and_window::{format_window_info_text, format_window_position};
use super::clipboard_media::format_clipboard_meta_text;
use super::clipboard_text::{
    MAX_CLIPBOARD_PREVIEW_BYTES, format_clipboard_stats_text, sample_clipboard_payload,
    sanitize_code_preview,
};
use crate::state::format_bytes_human;

type WindowPosCase = (Option<[usize; 2]>, &'static str, &'static str);
type ClipboardMetaCase = (bool, usize, bool, &'static str, &'static str);
type ClipboardStatsCase = (usize, bool, &'static str, &'static str);
type LocaleCopyPair = (&'static str, &'static str);

const ALL_17_BIDI_CHARS: [char; 17] = [
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}', '\u{202B}',
    '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}',
    '\u{FEFF}',
];

const fn bidi_table_is_strictly_sorted() -> bool {
    let mut i = 1;
    while i < ALL_17_BIDI_CHARS.len() {
        if ALL_17_BIDI_CHARS[i] as u32 <= ALL_17_BIDI_CHARS[i - 1] as u32 {
            return false;
        }
        i += 1;
    }
    true
}

fn make_window(
    id: u64,
    app_id: Option<&str>,
    pid: Option<i32>,
    workspace_id: Option<u64>,
    pos: Option<[usize; 2]>,
    window_size: [i32; 2],
) -> NiriWindow {
    NiriWindow {
        id,
        title: Some("Term".to_string()),
        app_id: app_id.map(str::to_string),
        pid,
        workspace_id,
        is_focused: false,
        is_floating: pos.is_none(),
        is_urgent: false,
        layout: NiriWindowLayout {
            pos_in_scrolling_layout: pos,
            tile_size: [f64::from(window_size[0]), f64::from(window_size[1])],
            window_size,
            tile_pos_in_workspace_view: None,
            window_offset_in_tile: [0.0, 0.0],
        },
        focus_timestamp: None,
    }
}

#[test]
fn const_invariants_and_canonical_17_bidi_predicate() {
    const { assert!(ALL_17_BIDI_CHARS.len() == 17) };
    const { assert!(bidi_table_is_strictly_sorted()) };
    const { assert!(MAX_CODE_PREVIEW_CHARS > 0) };
    const { assert!(MAX_CODE_PREVIEW_CHARS == 3072) };
    const { assert!(MAX_CODE_PREVIEW_CHARS < 16 * 1024) };
    const { assert!(UiLocale::ALL.len() == 2) };
    const { assert!(std::mem::size_of::<NiriWindow>() > 0) };

    for ch in ALL_17_BIDI_CHARS {
        assert!(is_bidi_format_char(ch), "missing canonical char {ch:?}");
    }
    for safe in [
        'a', ' ', '\n', '\r', '\t', '…', '中', '🦀', '\x00', '\x7F', '\u{0085}', '\u{061B}',
        '\u{061D}', '\u{200A}', '\u{2010}', '\u{2029}', '\u{202F}', '\u{205F}', '\u{2061}',
        '\u{2065}', '\u{206A}', '\u{FEFE}', '\u{FFFD}',
    ] {
        assert!(!is_bidi_format_char(safe), "false positive {safe:?}");
    }
}

#[test]
fn window_position_formats_scrolling_floating_and_boundary_coords() {
    let cases: [WindowPosCase; 5] = [
        (Some([2, 3]), "第 2 列 · 第 3 格", "Column 2 · Tile 3"),
        (Some([0, 0]), "第 0 列 · 第 0 格", "Column 0 · Tile 0"),
        (Some([1, 1]), "第 1 列 · 第 1 格", "Column 1 · Tile 1"),
        (
            Some([usize::MAX, 42]),
            "第 18446744073709551615 列 · 第 42 格",
            "Column 18446744073709551615 · Tile 42",
        ),
        (None, "浮动窗口层", "Floating Layer"),
    ];

    for (pos, expected_zh, expected_en) in cases {
        let zh = format_window_position(pos, UiLocale::ZhCn);
        let en = format_window_position(pos, UiLocale::EnUs);
        if !matches!(pos, Some([usize::MAX, _])) {
            assert_eq!(zh, expected_zh);
            assert_eq!(en, expected_en);
        } else {
            // Avoid target-width assumptions on 32-bit vs 64-bit `usize::MAX`.
            let max_s = usize::MAX.to_string();
            assert_eq!(zh, format!("第 {max_s} 列 · 第 42 格"));
            assert_eq!(en, format!("Column {max_s} · Tile 42"));
        }
        assert_eq!(validate_single_language_copy(UiLocale::ZhCn, &zh), Ok(()));
        assert_eq!(validate_single_language_copy(UiLocale::EnUs, &en), Ok(()));
    }
}

#[test]
fn window_info_text_handles_present_missing_and_hostile_app_ids() {
    let win_full = make_window(7, Some("Alacritty"), Some(4242), Some(3), Some([1, 2]), [1200, 800]);
    let zh = format_window_info_text(&win_full, UiLocale::ZhCn);
    assert!(zh.contains("应用标识：Alacritty"));
    assert!(zh.contains("PID：4242"));
    assert!(zh.contains("工作区：#3"));
    assert!(zh.contains("空间坐标：第 1 列 · 第 2 格"));
    assert!(zh.contains("尺寸：1200px × 800px"));

    let win_empty = NiriWindow {
        id: 8,
        title: None,
        app_id: None,
        pid: None,
        workspace_id: None,
        is_focused: false,
        is_floating: true,
        is_urgent: false,
        layout: NiriWindowLayout::default(),
        focus_timestamp: None,
    };
    let en = format_window_info_text(&win_empty, UiLocale::EnUs);
    assert!(en.contains("App ID: -"));
    assert!(en.contains("PID: -"));
    assert!(en.contains("Workspace: -"));
    assert!(en.contains("Position: Floating Layer"));
    assert!(en.contains("Size: 0px × 0px"));
    assert_eq!(validate_single_language_copy(UiLocale::EnUs, &en), Ok(()));

    // Empty, whitespace-only, control-only, and Bidi-only `app_id` values must fall back to "-".
    let mut only_invisible = String::from(" \r\n\t\x00\x07\x0B\x0C\x1B\x7F\u{0085}\u{00A0}\u{3000}");
    only_invisible.extend(ALL_17_BIDI_CHARS);
    for bad_id in ["", "   \t\r\n  ", only_invisible.as_str()] {
        let w = make_window(9, Some(bad_id), None, None, None, [0, 0]);
        let zh_bad = format_window_info_text(&w, UiLocale::ZhCn);
        let en_bad = format_window_info_text(&w, UiLocale::EnUs);
        assert!(zh_bad.contains("应用标识：-\n"), "bad_id={bad_id:?}: {zh_bad}");
        assert!(en_bad.contains("App ID: -\n"), "bad_id={bad_id:?}: {en_bad}");
    }

    // Hostile `app_id` with embedded Bidi, C0/C1 controls, and Unicode whitespace must collapse cleanly.
    let mut hostile_id = String::from("  \u{202E}org\r\n\t\x0B\x0C\u{0085}\u{00A0}\u{3000}foo");
    hostile_id.extend(ALL_17_BIDI_CHARS);
    hostile_id.push_str("\x00\x07\x1B\x7F\u{2003}bar  ");
    let w_hostile = make_window(10, Some(&hostile_id), Some(i32::MAX), Some(u64::MAX), Some([3, 4]), [i32::MAX, 0]);
    let info_hostile = format_window_info_text(&w_hostile, UiLocale::EnUs);
    assert!(info_hostile.contains("App ID: org foo bar\n"));
    assert!(info_hostile.contains(&format!("PID: {}\n", i32::MAX)));
    assert!(info_hostile.contains(&format!("Workspace: #{}\n", u64::MAX)));
    assert!(info_hostile.contains(&format!("Size: {}px × 0px", i32::MAX)));
    assert!(
        !info_hostile.chars().any(is_bidi_format_char),
        "Bidi char leaked: {info_hostile:?}"
    );
    assert!(
        !info_hostile.chars().any(|c| c.is_control() && c != '\n'),
        "control char leaked: {info_hostile:?}"
    );

    // CJK and emoji in `app_id` are preserved verbatim without mangling.
    let w_cjk = make_window(11, Some("桌面终端🦀"), Some(123), Some(1), Some([1, 1]), [800, 600]);
    assert!(format_window_info_text(&w_cjk, UiLocale::ZhCn).contains("应用标识：桌面终端🦀\n"));
}

#[test]
fn clipboard_meta_text_covers_kind_pin_and_byte_unit_boundaries() {
    let cases: [ClipboardMetaCase; 8] = [
        (false, 0, false, "剪贴板文本 · 0B", "Clipboard Text · 0B"),
        (false, 64, false, "剪贴板文本 · 64B", "Clipboard Text · 64B"),
        (
            false,
            1023,
            true,
            "剪贴板文本 · 1023B · 已置顶",
            "Clipboard Text · 1023B · Pinned",
        ),
        (
            true,
            1024,
            true,
            "剪贴板图像 · 1.0KiB · 已置顶",
            "Clipboard Image · 1.0KiB · Pinned",
        ),
        (
            true,
            1536,
            false,
            "剪贴板图像 · 1.5KiB",
            "Clipboard Image · 1.5KiB",
        ),
        (
            false,
            1024 * 1024 - 1,
            false,
            "剪贴板文本 · 1024.0KiB",
            "Clipboard Text · 1024.0KiB",
        ),
        (
            true,
            1024 * 1024,
            false,
            "剪贴板图像 · 1.00MiB",
            "Clipboard Image · 1.00MiB",
        ),
        (
            true,
            2 * 1024 * 1024 + 512 * 1024,
            true,
            "剪贴板图像 · 2.50MiB · 已置顶",
            "Clipboard Image · 2.50MiB · Pinned",
        ),
    ];

    for (is_image, len, pinned, expected_zh, expected_en) in cases {
        let zh = format_clipboard_meta_text(is_image, len, pinned, UiLocale::ZhCn);
        let en = format_clipboard_meta_text(is_image, len, pinned, UiLocale::EnUs);
        assert_eq!(zh, expected_zh);
        assert_eq!(en, expected_en);
        assert!(zh.contains(&format_bytes_human(len)));
        assert!(en.contains(&format_bytes_human(len)));
        assert_eq!(validate_single_language_copy(UiLocale::ZhCn, &zh), Ok(()));
        assert_eq!(validate_single_language_copy(UiLocale::EnUs, &en), Ok(()));
    }
}

#[test]
fn clipboard_stats_text_covers_zero_singular_plural_truncated_and_max() {
    let cases: [ClipboardStatsCase; 8] = [
        (0, false, "共 0 行", "0 lines"),
        (0, true, "共 0+ 行", "0+ lines"),
        (1, false, "共 1 行", "1 line"),
        (1, true, "共 1+ 行", "1+ lines"),
        (5, false, "共 5 行", "5 lines"),
        (5, true, "共 5+ 行", "5+ lines"),
        (12, false, "共 12 行", "12 lines"),
        (12, true, "共 12+ 行", "12+ lines"),
    ];

    for (lines, truncated, expected_zh, expected_en) in cases {
        let zh = format_clipboard_stats_text(lines, truncated, UiLocale::ZhCn);
        let en = format_clipboard_stats_text(lines, truncated, UiLocale::EnUs);
        assert_eq!(zh, expected_zh);
        assert_eq!(en, expected_en);
        assert_eq!(validate_single_language_copy(UiLocale::ZhCn, &zh), Ok(()));
        assert_eq!(validate_single_language_copy(UiLocale::EnUs, &en), Ok(()));
    }

    let max_zh = format_clipboard_stats_text(usize::MAX, true, UiLocale::ZhCn);
    let max_en = format_clipboard_stats_text(usize::MAX, true, UiLocale::EnUs);
    assert_eq!(max_zh, format!("共 {}+ 行", usize::MAX));
    assert_eq!(max_en, format!("{}+ lines", usize::MAX));
}

#[test]
fn sample_clipboard_payload_uses_pre_lossy_length_for_truncation() {
    let (empty_text, empty_trunc) = sample_clipboard_payload(b"");
    assert_eq!(empty_text, "");
    assert!(!empty_trunc);

    // Single valid line: not truncated, English stats use singular "1 line".
    let (single_text, single_trunc) = sample_clipboard_payload(b"hello");
    assert_eq!(single_text, "hello");
    assert!(!single_trunc);
    assert_eq!(
        format_clipboard_stats_text(1, single_trunc, UiLocale::EnUs),
        "1 line"
    );

    // Exact 16 KiB ASCII cap is not truncated; +1 byte is truncated.
    let exact_ascii = vec![b'a'; MAX_CLIPBOARD_PREVIEW_BYTES];
    let (exact_text, exact_trunc) = sample_clipboard_payload(&exact_ascii);
    assert_eq!(exact_text.len(), MAX_CLIPBOARD_PREVIEW_BYTES);
    assert!(!exact_trunc);

    let over_ascii = vec![b'a'; MAX_CLIPBOARD_PREVIEW_BYTES + 1];
    let (over_text, over_trunc) = sample_clipboard_payload(&over_ascii);
    assert_eq!(over_text.len(), MAX_CLIPBOARD_PREVIEW_BYTES);
    assert!(over_trunc);

    // Invalid UTF-8 bytes expand 3x to U+FFFD (EF BF BD): exact cap must NOT truncate.
    let exact_invalid = vec![0xFF; MAX_CLIPBOARD_PREVIEW_BYTES];
    let (exact_inv_text, exact_inv_trunc) = sample_clipboard_payload(&exact_invalid);
    assert_eq!(exact_inv_text.len(), 3 * MAX_CLIPBOARD_PREVIEW_BYTES);
    assert!(!exact_inv_trunc);

    // Over cap invalid UTF-8 expands past `raw.len()`, yet pre-lossy comparison MUST still
    // report truncation so the stats label keeps its "+" suffix and plural "1+ lines".
    let over_invalid = vec![0xFF; MAX_CLIPBOARD_PREVIEW_BYTES + 1];
    let (over_inv_text, over_inv_trunc) = sample_clipboard_payload(&over_invalid);
    assert_eq!(over_inv_text.len(), 3 * MAX_CLIPBOARD_PREVIEW_BYTES);
    assert!(over_inv_text.len() > over_invalid.len());
    assert!(over_inv_trunc);
    let sampled_lines = over_inv_text.as_bytes().iter().filter(|&&b| b == b'\n').count() + 1;
    assert_eq!(sampled_lines, 1);
    assert_eq!(
        format_clipboard_stats_text(sampled_lines, over_inv_trunc, UiLocale::ZhCn),
        "共 1+ 行"
    );
    assert_eq!(
        format_clipboard_stats_text(sampled_lines, over_inv_trunc, UiLocale::EnUs),
        "1+ lines"
    );
}

#[test]
fn sanitize_code_preview_strips_all_17_bidi_and_all_controls_except_lf_tab() {
    assert_eq!(sanitize_code_preview(""), "");
    assert_eq!(sanitize_code_preview("ab\0cd\0ef"), "abcdef");

    for ch in ALL_17_BIDI_CHARS {
        let wrapped = format!("x{ch}y");
        assert_eq!(
            sanitize_code_preview(&wrapped),
            "xy",
            "failed to strip Bidi/format char {ch:?}"
        );
        let standalone = ch.to_string();
        assert_eq!(
            sanitize_code_preview(&standalone),
            "",
            "failed to strip standalone Bidi/format char {ch:?}"
        );
    }

    // Exhaustively check all 65 C0 (0x00..=0x1F), DEL (0x7F), and C1 (0x80..=0x9F) control chars.
    let controls = ('\u{0000}'..='\u{001F}')
        .chain(std::iter::once('\u{007F}'))
        .chain('\u{0080}'..='\u{009F}');
    let mut count = 0_usize;
    for ch in controls {
        count += 1;
        let wrapped = format!("A{ch}B");
        let expected = match ch {
            '\n' => "A\nB",
            '\t' => "A\tB",
            _ => "AB",
        };
        assert_eq!(
            sanitize_code_preview(&wrapped),
            expected,
            "control mismatch for {ch:?}"
        );
    }
    assert_eq!(count, 65);

    // Unicode whitespace, CJK, emoji, and lossy UTF-8 replacement chars are preserved intact.
    let mixed = "  你好\t世界\r\n🦀\u{00A0}\u{2003}\u{3000}\u{FFFD}\u{202E}\x00\x1B!";
    assert_eq!(
        sanitize_code_preview(mixed),
        "  你好\t世界\n🦀\u{00A0}\u{2003}\u{3000}\u{FFFD}!"
    );
}

#[test]
fn sanitize_code_preview_bounds_cjk_emoji_and_ignores_stripped_prefix_budget() {
    // Exact limit and limit + 50 for ASCII, CJK, and 4-byte emoji.
    for ch in ['x', '中', '🦀'] {
        let exact: String = std::iter::repeat_n(ch, MAX_CODE_PREVIEW_CHARS).collect();
        let exact_out = sanitize_code_preview(&exact);
        assert_eq!(exact_out, exact);
        assert_eq!(exact_out.chars().count(), MAX_CODE_PREVIEW_CHARS);

        let oversized: String = std::iter::repeat_n(ch, MAX_CODE_PREVIEW_CHARS + 50).collect();
        let over_out = sanitize_code_preview(&oversized);
        assert_eq!(over_out.chars().count(), MAX_CODE_PREVIEW_CHARS);
        assert!(over_out.chars().all(|c| c == ch));
    }

    // Leading Bidi/control chars are filtered BEFORE `.take(MAX_CODE_PREVIEW_CHARS)`.
    let mut prefixed = String::new();
    for _ in 0..50 {
        prefixed.extend(ALL_17_BIDI_CHARS);
        prefixed.push_str("\0\r\x07\x1B\x7F\u{0085}");
    }
    let payload: String = "字\n\t🦀".chars().cycle().take(MAX_CODE_PREVIEW_CHARS).collect();
    prefixed.push_str(&payload);
    prefixed.push_str("EXTRA_TAIL");

    let sanitized = sanitize_code_preview(&prefixed);
    assert_eq!(sanitized, payload);
    assert_eq!(sanitized.chars().count(), MAX_CODE_PREVIEW_CHARS);
    assert!(!sanitized.chars().any(is_bidi_format_char));
    assert!(
        !sanitized
            .chars()
            .any(|c| c.is_control() && c != '\n' && c != '\t')
    );
}

#[test]
fn preview_items_media_static_ui_copy_passes_single_language_validation() {
    let pairs: [LocaleCopyPair; 19] = [
        ("启动命令：", "Command: "),
        ("启动应用 (Enter)", "Launch App (Enter)"),
        ("使用独显启动", "Launch on dGPU"),
        ("未命名窗口", "Untitled Window"),
        ("聚焦此窗口 (Enter)", "Focus Window (Enter)"),
        ("关闭窗口 (Ctrl+W)", "Close Window (Ctrl+W)"),
        ("浮动窗口层", "Floating Layer"),
        ("剪贴板图像", "Clipboard Image"),
        ("剪贴板文本", "Clipboard Text"),
        (" · 已置顶", " · Pinned"),
        ("自动粘贴 (Enter)", "Auto-Paste (Enter)"),
        ("取消置顶", "Unpin"),
        ("置顶 (Ctrl+P)", "Pin (Ctrl+P)"),
        (
            "图像头已损坏或截断，原始字节仍可安全复制",
            "Corrupt or truncated image header; raw bytes remain copyable",
        ),
        ("正在加载图像预览…", "Loading image preview…"),
        ("正在识别…", "Scanning…"),
        ("提取文字", "Extract Text"),
        ("复制纯文本", "Copy Plain"),
        ("打开链接", "Open Link"),
    ];

    for loc in UiLocale::ALL {
        for (zh, en) in pairs {
            let text = tr(loc, zh, en);
            assert_eq!(
                validate_single_language_copy(loc, text),
                Ok(()),
                "copy purity violation ({loc}): {text:?}"
            );
        }

        let dim_txt = if loc.is_zh() {
            "像素尺寸：1920px × 1080px"
        } else {
            "Dimensions: 1920px × 1080px"
        };
        assert_eq!(validate_single_language_copy(loc, dim_txt), Ok(()));
    }
}
