//! Unit tests for `apply_live::hydrate_and_resolve` pure numeric and error-token sanitizers.

use niridesk_design::{MAX_OPACITY_OVERRIDE, MIN_OPACITY_OVERRIDE};

use super::hydrate_and_resolve::{
    sanitize_font_scale, sanitize_mono_size, sanitize_opacity_override, sanitize_theme_err_token,
};

#[test]
fn theme_numeric_sanitizers_clamp_and_reject_non_finite_values() {
    assert_eq!(sanitize_opacity_override(None), None);
    assert_eq!(sanitize_opacity_override(Some(f32::NAN)), None);
    assert_eq!(sanitize_opacity_override(Some(f32::INFINITY)), None);
    assert_eq!(sanitize_opacity_override(Some(f32::NEG_INFINITY)), None);
    assert_eq!(
        sanitize_opacity_override(Some(0.20)),
        Some(MIN_OPACITY_OVERRIDE)
    );
    assert_eq!(
        sanitize_opacity_override(Some(1.40)),
        Some(MAX_OPACITY_OVERRIDE)
    );
    assert_eq!(sanitize_opacity_override(Some(0.82)), Some(0.82));

    assert_eq!(sanitize_font_scale(Some(0.50), 1.0), 0.85);
    assert_eq!(sanitize_font_scale(Some(1.90), 1.0), 1.35);
    assert_eq!(sanitize_font_scale(Some(1.10), 1.0), 1.10);
    assert_eq!(sanitize_font_scale(Some(f32::NAN), 1.15), 1.15);
    assert_eq!(sanitize_font_scale(Some(f32::INFINITY), 0.50), 0.85);
    assert_eq!(sanitize_font_scale(None, f32::NAN), 1.0);
    assert_eq!(sanitize_font_scale(Some(f32::NEG_INFINITY), f32::INFINITY), 1.0);

    assert_eq!(sanitize_mono_size(f64::NAN), None);
    assert_eq!(sanitize_mono_size(f64::INFINITY), None);
    assert_eq!(sanitize_mono_size(5.9), None);
    assert_eq!(sanitize_mono_size(32.1), None);
    assert_eq!(sanitize_mono_size(11.5), None);
    assert_eq!(sanitize_mono_size(11.52), None);
    assert_eq!(sanitize_mono_size(6.0), Some(6.0));
    assert_eq!(sanitize_mono_size(32.0), Some(32.0));
    assert_eq!(sanitize_mono_size(13.0), Some(13.0));
}

#[test]
fn sanitize_theme_err_token_strips_bidi_controls_and_caps_length() {
    let dirty = "  bad\u{202E}\u{2066}\u{200E}\u{200F}\u{061C}\0\x07\x1B\u{0085}\r\n\t   preset\u{2069}\u{202C}  ";
    assert_eq!(sanitize_theme_err_token(dirty), "bad preset");
    assert_eq!(sanitize_theme_err_token("\0\r\n\t\u{202A}\u{2067}   "), "");

    let exact_64 = "a".repeat(64);
    assert_eq!(sanitize_theme_err_token(&format!("  {exact_64}   ")), exact_64);

    let over_64 = "b".repeat(80);
    let capped = sanitize_theme_err_token(&over_64);
    assert_eq!(capped.chars().count(), 64);
    assert!(capped.ends_with('…'));

    // Trailing space before the ellipsis slot must be trimmed.
    let space_before_cap = format!("{} bc", "c".repeat(62));
    let capped_trimmed = sanitize_theme_err_token(&space_before_cap);
    assert_eq!(capped_trimmed, format!("{}…", "c".repeat(62)));
    assert!(!capped_trimmed.ends_with(" …"));
}
