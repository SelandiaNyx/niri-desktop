//! Headless unit tests for `window::ctrl_k_jump` covering whitespace-first bounded Bidi
//! sanitization, digit shortcuts, selection/scroll arithmetic, and pure `tr()` copy.

use niridesk_design::validate_single_language_copy;
use niridesk_ipc::{StudioTab, UiLocale};

use super::sanitize::{
    MAX_JUMP_BADGE_CHARS, MAX_JUMP_QUERY_CHARS, sanitize_jump_label, sanitize_query_seed,
};
use super::shortcuts::{
    compute_row_scroll_target, next_selection_index, tab_for_digit_shortcut,
};
use super::view::{
    empty_state_body, empty_state_title, overlay_hint, overlay_placeholder, overlay_title,
};

#[test]
fn digit_shortcuts_cover_top_row_and_numpad_for_all_ten_domains() {
    let cases = [
        (gdk4::Key::_1, gdk4::Key::KP_1, StudioTab::Appearance),
        (gdk4::Key::_2, gdk4::Key::KP_2, StudioTab::Wallpapers),
        (gdk4::Key::_3, gdk4::Key::KP_3, StudioTab::DisplayInput),
        (gdk4::Key::_4, gdk4::Key::KP_4, StudioTab::AudioCapture),
        (gdk4::Key::_5, gdk4::Key::KP_5, StudioTab::NetworkRemote),
        (
            gdk4::Key::_6,
            gdk4::Key::KP_6,
            StudioTab::PerformanceGaming,
        ),
        (gdk4::Key::_7, gdk4::Key::KP_7, StudioTab::StorageServices),
        (gdk4::Key::_8, gdk4::Key::KP_8, StudioTab::PackagesSecurity),
        (
            gdk4::Key::_9,
            gdk4::Key::KP_9,
            StudioTab::NotificationsKeybinds,
        ),
        (gdk4::Key::_0, gdk4::Key::KP_0, StudioTab::ConfigsAudit),
    ];
    for (top, kp, expected) in cases {
        assert_eq!(tab_for_digit_shortcut(top), Some(expected));
        assert_eq!(tab_for_digit_shortcut(kp), Some(expected));
    }
    assert_eq!(tab_for_digit_shortcut(gdk4::Key::k), None);
    assert_eq!(tab_for_digit_shortcut(gdk4::Key::Home), None);
}

#[test]
fn sanitize_jump_label_collapses_whitespace_before_control_and_strips_bidi() {
    let dirty = "  \u{202E}Super+K\r\n\t\u{00A0}\u{200B}Open\u{2066}Menu\u{2069}\u{0007}\u{FEFF}\u{061C}  ";
    assert_eq!(sanitize_jump_label(dirty, 64), "Super+K OpenMenu");

    let only_noise = "\r\n\t\u{0000}\u{202E}\u{200B}\u{FEFF}\u{2060}";
    assert_eq!(sanitize_jump_label(only_noise, 64), "");

    let long_cjk = "测试超长快捷键标题".repeat(8);
    let clamped = sanitize_jump_label(&long_cjk, 12);
    assert_eq!(clamped.chars().count(), 12);
    assert!(clamped.ends_with('…'));

    assert_eq!(sanitize_jump_label("abc", 0), "");
    assert_eq!(sanitize_jump_label("abcdef", 1), "…");

    // Trailing space before truncation point must be trimmed before appending '…'.
    let spaced = "alpha beta gamma";
    let trimmed = sanitize_jump_label(spaced, 7);
    assert_eq!(trimmed, "alpha…");
    assert_eq!(
        sanitize_jump_label("a".repeat(80).as_str(), MAX_JUMP_BADGE_CHARS)
            .chars()
            .count(),
        MAX_JUMP_BADGE_CHARS
    );
}

#[test]
fn sanitize_query_seed_strips_bidi_and_bounds_without_ellipsis() {
    assert_eq!(
        sanitize_query_seed("  \u{202E}pipewire\n\t\u{200F}volume  "),
        "pipewire volume"
    );
    let huge = "x".repeat(MAX_JUMP_QUERY_CHARS + 50);
    let cleaned = sanitize_query_seed(&huge);
    assert_eq!(cleaned.chars().count(), MAX_JUMP_QUERY_CHARS);
    assert!(!cleaned.ends_with('…'));
}

#[test]
fn selection_and_scroll_helpers_handle_wraparound_and_bounds() {
    assert_eq!(next_selection_index(0, 0, true), None);
    assert_eq!(next_selection_index(0, 0, false), None);
    assert_eq!(next_selection_index(0, 3, true), Some(1));
    assert_eq!(next_selection_index(2, 3, true), Some(0));
    assert_eq!(next_selection_index(0, 3, false), Some(2));
    assert_eq!(next_selection_index(-1, 4, true), Some(1));
    assert_eq!(next_selection_index(-1, 4, false), Some(3));

    assert_eq!(compute_row_scroll_target(40.0, 30.0, 0.0, 200.0), None);
    assert_eq!(compute_row_scroll_target(10.0, 30.0, 50.0, 200.0), Some(10.0));
    assert_eq!(compute_row_scroll_target(-5.0, 30.0, 50.0, 200.0), Some(0.0));
    assert_eq!(
        compute_row_scroll_target(190.0, 40.0, 0.0, 200.0),
        Some(30.0)
    );
    assert_eq!(compute_row_scroll_target(190.0, 40.0, 0.0, 0.0), None);
}

#[test]
fn ctrl_k_overlay_copy_passes_strict_single_language_validation() {
    for loc in UiLocale::ALL {
        for text in [
            overlay_title(loc),
            overlay_hint(loc),
            overlay_placeholder(loc),
            empty_state_title(loc),
            empty_state_body(loc),
        ] {
            assert_eq!(
                validate_single_language_copy(loc, text),
                Ok(()),
                "copy {text:?} failed single-language check for {loc}"
            );
        }
    }
}
