//! Unit tests for pure formatting and sanitization helpers inside `preview_items_media`.
//!
//! ## What This Module Owns
//! - Headless verification of localized window position/info formatting, clipboard metadata headers,
//!   sampled text line-count stats, and NUL-stripping / bounded code preview truncation.
//!
//! ## What This Module Does NOT Own
//! - Interactive GTK widget tests (covered in `surfaces/omniray/tests.rs`).
//! - Clipboard transform/OCR tests (covered in `surfaces/omniray/clipboard_ops/tests.rs`).

use niridesk_ipc::UiLocale;
use niridesk_sys::{NiriWindow, NiriWindowLayout};

use super::super::listbox_and_icons::MAX_CODE_PREVIEW_CHARS;
use super::app_and_window::{format_window_info_text, format_window_position};
use super::clipboard_media::format_clipboard_meta_text;
use super::clipboard_text::{format_clipboard_stats_text, sanitize_code_preview};

#[test]
fn window_position_formats_scrolling_and_floating_in_both_locales() {
    assert_eq!(
        format_window_position(Some([2, 3]), UiLocale::ZhCn),
        "第 2 列 · 第 3 格"
    );
    assert_eq!(
        format_window_position(Some([2, 3]), UiLocale::EnUs),
        "Column 2 · Tile 3"
    );
    assert_eq!(format_window_position(None, UiLocale::ZhCn), "浮动窗口层");
    assert_eq!(
        format_window_position(None, UiLocale::EnUs),
        "Floating Layer"
    );
}

#[test]
fn window_info_text_handles_present_and_missing_optional_fields() {
    let win_full = NiriWindow {
        id: 7,
        title: Some("Term".to_string()),
        app_id: Some("Alacritty".to_string()),
        pid: Some(4242),
        workspace_id: Some(3),
        is_focused: true,
        is_floating: false,
        is_urgent: false,
        layout: NiriWindowLayout {
            pos_in_scrolling_layout: Some([1, 2]),
            tile_size: [1200.0, 800.0],
            window_size: [1200, 800],
            tile_pos_in_workspace_view: None,
            window_offset_in_tile: [0.0, 0.0],
        },
        focus_timestamp: None,
    };
    let zh = format_window_info_text(&win_full, UiLocale::ZhCn);
    assert!(zh.contains("应用标识：Alacritty"));
    assert!(zh.contains("PID：4242"));
    assert!(zh.contains("工作区：#3"));
    assert!(zh.contains("第 1 列 · 第 2 格"));
    assert!(zh.contains("1200px × 800px"));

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
}

#[test]
fn clipboard_meta_text_covers_kind_and_pin_states() {
    let zh_img_pin = format_clipboard_meta_text(true, 1024, true, UiLocale::ZhCn);
    assert!(zh_img_pin.starts_with("剪贴板图像 · "));
    assert!(zh_img_pin.ends_with(" · 已置顶"));

    let en_txt = format_clipboard_meta_text(false, 64, false, UiLocale::EnUs);
    assert!(en_txt.starts_with("Clipboard Text · "));
    assert!(!en_txt.contains("Pinned"));
}

#[test]
fn clipboard_stats_and_code_sanitization_match_contract() {
    assert_eq!(format_clipboard_stats_text(5, false, UiLocale::ZhCn), "共 5 行");
    assert_eq!(format_clipboard_stats_text(5, true, UiLocale::ZhCn), "共 5+ 行");
    assert_eq!(format_clipboard_stats_text(12, false, UiLocale::EnUs), "12 lines");
    assert_eq!(format_clipboard_stats_text(12, true, UiLocale::EnUs), "12+ lines");

    assert_eq!(sanitize_code_preview("ab\0cd\0ef"), "abcdef");

    let oversized = "x".repeat(MAX_CODE_PREVIEW_CHARS + 50);
    assert_eq!(sanitize_code_preview(&oversized).chars().count(), MAX_CODE_PREVIEW_CHARS);
}
