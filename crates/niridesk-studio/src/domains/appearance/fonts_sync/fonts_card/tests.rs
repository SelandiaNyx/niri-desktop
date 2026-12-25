//! Headless unit tests for `fonts_card::sanitize` (Bidi/control sanitization, finite size
//! clamps, single-language display formatting, and read-only button gating).
//!
//! - **What this file owns**: Pure Rust tests runnable without a display server or GTK init.
//! - **Explicitly does NOT own**: Interactive GTK signal tests or live Fontconfig probing.

use niridesk_ipc::UiLocale;

use crate::domains::BadgeKind;

use super::sanitize::{
    CURSOR_SIZE_MAX_PX, CURSOR_SIZE_MIN_PX, FONT_SIZE_MAX_PT, FONT_SIZE_MIN_PT,
    clamp_cursor_size_f64, clamp_cursor_size_px, clamp_font_size_f64, clamp_font_size_pt,
    effective_apply_sensitive, format_cursor_badge_text, format_discovery_summary,
    format_font_badge_text, format_icon_badge_text, format_icon_meta_text,
    format_nerd_badge_state, sanitize_display_text,
};

fn contains_han(s: &str) -> bool {
    s.chars().any(|c| ('\u{4E00}'..='\u{9FFF}').contains(&c))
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
fn font_and_cursor_size_clamps_guard_non_finite_and_bounds() {
    assert_eq!(clamp_font_size_pt(0), FONT_SIZE_MIN_PT);
    assert_eq!(clamp_font_size_pt(10), 10);
    assert_eq!(clamp_font_size_pt(999), FONT_SIZE_MAX_PT);

    assert_eq!(clamp_font_size_f64(f64::NAN, 11), 11);
    assert_eq!(clamp_font_size_f64(f64::INFINITY, 2), FONT_SIZE_MIN_PT);
    assert_eq!(clamp_font_size_f64(f64::NEG_INFINITY, 100), FONT_SIZE_MAX_PT);
    assert_eq!(clamp_font_size_f64(13.6, 10), 14);
    assert_eq!(clamp_font_size_f64(3.0, 10), FONT_SIZE_MIN_PT);
    assert_eq!(clamp_font_size_f64(72.0, 10), FONT_SIZE_MAX_PT);

    assert_eq!(clamp_cursor_size_px(0), CURSOR_SIZE_MIN_PX);
    assert_eq!(clamp_cursor_size_px(24), 24);
    assert_eq!(clamp_cursor_size_px(256), CURSOR_SIZE_MAX_PX);

    assert_eq!(clamp_cursor_size_f64(f64::NAN, 24), 24);
    assert_eq!(clamp_cursor_size_f64(f64::INFINITY, 4), CURSOR_SIZE_MIN_PX);
    assert_eq!(clamp_cursor_size_f64(f64::NEG_INFINITY, 200), CURSOR_SIZE_MAX_PX);
    assert_eq!(clamp_cursor_size_f64(31.7, 24), 32);
    assert_eq!(clamp_cursor_size_f64(8.0, 24), CURSOR_SIZE_MIN_PX);
    assert_eq!(clamp_cursor_size_f64(128.0, 24), CURSOR_SIZE_MAX_PX);
}

#[test]
fn badge_and_meta_formatters_sanitize_and_clamp() {
    assert_eq!(
        format_font_badge_text("\u{202E}\u{0000}", 12, UiLocale::ZhCn),
        "未设置"
    );
    assert_eq!(
        format_font_badge_text("", 12, UiLocale::EnUs),
        "Unset"
    );
    assert_eq!(
        format_font_badge_text("JetBrains\nMono\u{202E}", 100, UiLocale::EnUs),
        "JetBrains Mono 48"
    );

    assert_eq!(format_icon_badge_text("", UiLocale::ZhCn), "未设置");
    assert_eq!(format_icon_badge_text("  ", UiLocale::EnUs), "Unset");
    assert_eq!(
        format_icon_badge_text("Papirus\tDark\u{200F}", UiLocale::EnUs),
        "Papirus Dark"
    );

    assert_eq!(
        format_icon_meta_text(Some("Clean\nIcons\u{202E}"), "/usr/share/icons/Papirus"),
        "Clean Icons (/usr/share/icons/Papirus)"
    );
    assert_eq!(
        format_icon_meta_text(Some("   \u{200B}"), "/usr/share/icons/Adwaita"),
        "/usr/share/icons/Adwaita"
    );
    assert_eq!(format_icon_meta_text(None, ""), "XDG");

    assert_eq!(format_cursor_badge_text("", 8), "16px");
    assert_eq!(
        format_cursor_badge_text("Bibata\u{202D}-Modern", 120),
        "Bibata-Modern · 96px"
    );
}

#[test]
fn nerd_badge_summary_and_read_only_gate_respect_locale_purity() {
    let (warn_kind, warn_zh) = format_nerd_badge_state(false, false, 0, UiLocale::ZhCn);
    let (_, warn_en) = format_nerd_badge_state(false, false, 0, UiLocale::EnUs);
    assert_eq!(warn_kind, BadgeKind::Warn);
    assert!(!warn_zh.is_empty());
    assert!(!contains_han(&warn_en));

    let (ok_kind, ok_zh) = format_nerd_badge_state(true, true, 3, UiLocale::ZhCn);
    let (_, ok_en) = format_nerd_badge_state(true, true, 3, UiLocale::EnUs);
    assert_eq!(ok_kind, BadgeKind::Ok);
    assert!(ok_zh.contains("3"));
    assert!(ok_en.contains("3"));
    assert!(!contains_han(&ok_en));

    let (none_kind, _) = format_nerd_badge_state(true, false, 0, UiLocale::EnUs);
    assert_eq!(none_kind, BadgeKind::Neutral);

    let sum_zh = format_discovery_summary(12, 4, 3, 2, UiLocale::ZhCn);
    let sum_en = format_discovery_summary(12, 4, 3, 2, UiLocale::EnUs);
    assert!(sum_zh.contains("12") && sum_zh.contains("4") && sum_zh.contains("3") && sum_zh.contains("2"));
    assert!(sum_en.contains("12") && sum_en.contains("4") && sum_en.contains("3") && sum_en.contains("2"));
    assert!(!contains_han(&sum_en));

    assert!(!effective_apply_sensitive(true, 5));
    assert!(!effective_apply_sensitive(false, 0));
    assert!(effective_apply_sensitive(false, 1));
}
