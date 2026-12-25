//! Headless unit tests for `appearance::terminal_studio::card` pure helpers.
//!
//! - **What this file owns**: Tests for segmented-control decoders, opacity snapping, preview
//!   spacing/label helpers, reset target resolution, and localized toast formatting.
//! - **Safety boundaries**: Pure headless tests; zero GTK display initialization or file writes.

use std::path::PathBuf;

use niridesk_design::validate_single_language_copy;
use niridesk_ipc::UiLocale;
use niridesk_sys::{
    InstalledTerminalInfo, TerminalCursorBlink, TerminalCursorShape, TerminalDecorations,
    TerminalKind, TerminalStudioPrefs, TerminalStudioState,
};

use super::actions::{
    format_apply_error_toast, format_apply_outcome_toast, format_reset_error_toast,
    resolve_reset_targets, sanitize_terminal_error,
};
use super::preview_sync::{
    clamp_font_size, decode_cursor_blink, decode_cursor_shape, decode_decorations,
    format_preview_last_line, preview_deco_label, preview_line_spacing, snap_opacity,
};

#[test]
fn card_decoders_and_preview_helpers_cover_bounds_and_fallbacks() {
    assert_eq!(decode_cursor_shape(0), TerminalCursorShape::Beam);
    assert_eq!(decode_cursor_shape(1), TerminalCursorShape::Block);
    assert_eq!(decode_cursor_shape(2), TerminalCursorShape::Underline);
    assert_eq!(decode_cursor_shape(99), TerminalCursorShape::Beam);

    assert_eq!(decode_cursor_blink(0), TerminalCursorBlink::On);
    assert_eq!(decode_cursor_blink(1), TerminalCursorBlink::Off);
    assert_eq!(decode_cursor_blink(2), TerminalCursorBlink::Always);
    assert_eq!(decode_cursor_blink(42), TerminalCursorBlink::On);

    assert_eq!(decode_decorations(0), TerminalDecorations::None);
    assert_eq!(decode_decorations(1), TerminalDecorations::Full);
    assert_eq!(decode_decorations(7), TerminalDecorations::None);

    assert!((snap_opacity(0.10) - 0.40).abs() < f32::EPSILON);
    assert!((snap_opacity(1.25) - 1.00).abs() < f32::EPSILON);
    assert!((snap_opacity(0.931) - 0.94).abs() < 1e-6);
    assert!((snap_opacity(f64::NAN) - TerminalStudioPrefs::default().opacity).abs() < 1e-6);

    assert_eq!(preview_line_spacing(-4), 0);
    assert_eq!(preview_line_spacing(-2), 0);
    assert_eq!(preview_line_spacing(2), 4);
    assert_eq!(preview_line_spacing(12), 14);

    assert!(format_preview_last_line(TerminalCursorShape::Block).ends_with('█'));
    assert!(format_preview_last_line(TerminalCursorShape::Beam).ends_with('▏'));
    assert!(format_preview_last_line(TerminalCursorShape::Underline).ends_with('_'));

    for loc in UiLocale::ALL {
        for show_bar in [false, true] {
            assert_eq!(
                validate_single_language_copy(loc, preview_deco_label(loc, show_bar)),
                Ok(())
            );
        }
    }
}

#[test]
fn card_resolve_reset_targets_filters_override_capable_or_falls_back() {
    assert_eq!(
        resolve_reset_targets(None),
        vec![
            TerminalKind::Alacritty,
            TerminalKind::Foot,
            TerminalKind::Kitty,
            TerminalKind::Ghostty,
        ]
    );

    let make_info = |kind: TerminalKind, supports_overrides| InstalledTerminalInfo {
        kind,
        binary: kind.display_name().to_lowercase(),
        display_name: kind.display_name().to_string(),
        installed: true,
        is_default: false,
        supports_overrides,
        supports_live_reload: false,
        config_path: None,
        override_path: None,
        override_active: false,
    };
    let state = TerminalStudioState {
        terminals: vec![
            make_info(TerminalKind::Alacritty, true),
            make_info(TerminalKind::WezTerm, false),
            make_info(TerminalKind::Ghostty, true),
        ],
        active_default: Some(TerminalKind::Alacritty),
        active_default_raw: None,
        prefs: TerminalStudioPrefs::default(),
        installed_shells: Vec::new(),
        current_shell: None,
        starship_installed: false,
        starship_config_exists: false,
        starship_config_path: PathBuf::from("/tmp/starship.toml"),
    };
    assert_eq!(
        resolve_reset_targets(Some(&state)),
        vec![TerminalKind::Alacritty, TerminalKind::Ghostty]
    );
}

#[test]
fn card_toast_formatters_localize_empty_applied_and_error_states() {
    for loc in UiLocale::ALL {
        let empty = format_apply_outcome_toast(loc, &[]);
        assert_eq!(validate_single_language_copy(loc, &empty), Ok(()));

        let applied =
            format_apply_outcome_toast(loc, &[TerminalKind::Alacritty, TerminalKind::Kitty]);
        assert!(applied.contains("Alacritty, Kitty"));

        let apply_err = format_apply_error_toast(loc, "disk full");
        assert!(apply_err.contains("disk full"));

        let reset_err = format_reset_error_toast(loc, "permission denied");
        assert!(reset_err.contains("permission denied"));
    }

    let def_sz = TerminalStudioPrefs::default().font_size_pt;
    assert!((clamp_font_size(f64::NAN) - def_sz).abs() < 1e-6);
    assert!((clamp_font_size(f64::INFINITY) - def_sz).abs() < 1e-6);
    assert!((clamp_font_size(f64::NEG_INFINITY) - def_sz).abs() < 1e-6);
    assert!((clamp_font_size(3.0) - 8.0).abs() < 1e-6);
    assert!((clamp_font_size(99.0) - 28.0).abs() < 1e-6);
    assert!((clamp_font_size(14.5) - 14.5).abs() < 1e-6);

    let dirty = " \u{202E}bad\r\n\tterm\u{0007}\u{2066}err\u{200F}\u{061C}  failed  ";
    let clean = sanitize_terminal_error(dirty, 64);
    assert_eq!(clean, "bad termerr failed");
    assert_eq!(sanitize_terminal_error("alpha beta gamma", 7), "alpha…");
    assert_eq!(sanitize_terminal_error("abcdefg", 7), "abcdefg");
    assert_eq!(sanitize_terminal_error("abcdefgh", 7), "abcdef…");
    assert_eq!(sanitize_terminal_error("abcdef g", 7), "abcdef…");
    assert_eq!(sanitize_terminal_error(" \u{202E}\n\t ", 16), "");
    assert!(format_apply_error_toast(UiLocale::ZhCn, "\u{202E}\n").contains("未知错误"));
    assert!(format_reset_error_toast(UiLocale::EnUs, "\t\u{0007}").contains("unknown error"));
}
