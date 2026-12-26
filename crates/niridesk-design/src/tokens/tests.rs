//! Unit tests for opacity override normalization and font/icon token injection guards.
//!
//! - **Owns**: Offline pure-logic tests for `tokens::{schema, resolver}`.

use super::*;
use crate::default_preset;

#[test]
fn resolve_opacity_override_handles_legacy_defaults_and_explicit_flags() {
    // Legacy files (missing `custom_opacity`) with historical defaults must NOT override glass.
    assert_eq!(resolve_opacity_override(1.0, None), None);
    assert_eq!(resolve_opacity_override(0.998, None), None);
    assert_eq!(resolve_opacity_override(0.95, None), None);
    assert_eq!(resolve_opacity_override(0.952, None), None);
    // Genuine legacy custom values and invalid/NaN values.
    assert_eq!(resolve_opacity_override(0.82, None), Some(0.82));
    assert_eq!(resolve_opacity_override(9.9, None), None);
    assert_eq!(resolve_opacity_override(0.2, None), None);
    assert_eq!(resolve_opacity_override(f32::NAN, None), None);
    // Explicit `custom_opacity: false` always yields preset-native glass.
    assert_eq!(resolve_opacity_override(1.0, Some(false)), None);
    assert_eq!(resolve_opacity_override(0.82, Some(false)), None);
    // Explicit `custom_opacity: true` honors the value and clamps bounds.
    assert_eq!(resolve_opacity_override(1.0, Some(true)), Some(1.0));
    assert_eq!(resolve_opacity_override(0.95, Some(true)), Some(0.95));
    assert_eq!(resolve_opacity_override(0.82, Some(true)), Some(0.82));
    assert_eq!(
        resolve_opacity_override(9.9, Some(true)),
        Some(MAX_OPACITY_OVERRIDE)
    );
    assert_eq!(
        resolve_opacity_override(0.1, Some(true)),
        Some(MIN_OPACITY_OVERRIDE)
    );
    assert_eq!(resolve_opacity_override(f32::NAN, Some(true)), None);
}

#[test]
fn font_and_icon_overrides_reject_injection_and_preserve_cjk_names() {
    let base = default_preset().resolve(ColorMode::Dark, EyeCareMode::Standard, false);
    let safe = base
        .clone()
        .with_icon_theme(Some("Papirus-Dark".to_string()))
        .with_font_overrides(
            Some("更纱黑体 SC, Inter"),
            Some("JetBrains Mono"),
            Some(12.5),
        );
    assert_eq!(safe.effective_icon_theme(), "Papirus-Dark");
    assert_eq!(safe.ui_sans_family, "更纱黑体 SC, Inter");
    assert_eq!(safe.mono_family, "JetBrains Mono");
    assert_eq!(safe.mono_size_pt, 12.5);

    // Injection payloads with CSS/KDL/control chars are ignored safely.
    let bad = base
        .clone()
        .with_icon_theme(Some("Bad; } color: red".to_string()))
        .with_font_overrides(
            Some("Inter\" ; font-size: 99px"),
            Some("Mono\nEvil"),
            Some(f32::NAN),
        );
    assert_eq!(bad.effective_icon_theme(), "Papirus-Dark");
    assert_eq!(bad.ui_sans_family, base.ui_sans_family);
    assert_eq!(bad.mono_family, base.mono_family);
    assert_eq!(bad.mono_size_pt, base.mono_size_pt);
}

#[test]
fn token_name_blocks_comments_and_bidi_and_font_scale_guards_non_finite() {
    for bad in [
        "Font/*comment",
        "Font*/comment",
        "Font//comment",
        "Font\u{061C}",
        "Font\u{200B}",
        "Font\u{202A}",
        "Font\u{202E}",
        "Font\u{2060}",
        "Font\u{2066}",
        "Font\u{2069}",
        "Font\u{FEFF}",
    ] {
        assert!(!is_safe_token_name(bad), "expected rejection for {bad:?}");
    }

    let mut theme = default_preset().resolve(ColorMode::Dark, EyeCareMode::Standard, false);
    theme.font_scale = f32::NAN;
    let updated = theme.with_font_overrides(None, None, Some(12.0));
    assert!(updated.mono_size_pt.is_finite());
    assert_eq!(updated.mono_size_pt, 12.0);
}
