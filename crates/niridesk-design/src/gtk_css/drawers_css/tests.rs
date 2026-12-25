//! Focused unit tests verifying `drawers_css` chunk assembly integrity, zero GTK 4.16+/Web CSS
//! tokens across all 19 presets × dark/light, and non-finite float safety on template inputs and
//! resolver override paths.

use super::{
    DRAWERS_AND_STOCK_CSS, osd_popovers, shell_controls, stock_controls, studio_omniray,
};
use crate::css_flatten::find_gtk416_css_tokens;
use crate::gtk_css::generate_shell_gtk4_css;
use crate::presets::all_presets;
use crate::tokens::{ColorMode, EyeCareMode};

/// Return the first delimiter-bounded CSS token that represents a non-finite float literal
/// (`NaN`, `inf`, `-inf`, `+inf`, `infinity`, with optional unit suffix such as `px`).
/// Valid CSS keywords like `infinite` or `sans-serif` are not flagged.
fn find_non_finite_css_token(css: &str) -> Option<String> {
    for raw in css.split(|ch: char| {
        matches!(ch, ':' | ';' | '(' | ')' | ',' | '{' | '}') || ch.is_ascii_whitespace()
    }) {
        if raw.is_empty() {
            continue;
        }
        let lower = raw.to_ascii_lowercase();
        let trimmed = lower.trim_start_matches(['+', '-']);
        let stem = trimmed
            .strip_suffix("px")
            .or_else(|| trimmed.strip_suffix("em"))
            .or_else(|| trimmed.strip_suffix("rem"))
            .or_else(|| trimmed.strip_suffix('%'))
            .unwrap_or(trimmed);
        if matches!(stem, "nan" | "inf" | "infinity") {
            return Some(raw.to_string());
        }
    }
    None
}

fn find_unresolved_placeholder(css: &str) -> Option<&str> {
    let bytes = css.as_bytes();
    for (idx, &b) in bytes.iter().enumerate() {
        if b == b'{'
            && idx + 1 < bytes.len()
            && (bytes[idx + 1].is_ascii_alphabetic() || bytes[idx + 1] == b'_')
            && let Some(end_rel) = css[idx + 1..].find('}')
        {
            return Some(&css[idx..=idx + 1 + end_rel]);
        }
    }
    None
}

#[test]
fn drawers_css_zero_web_tokens_and_exact_chunk_concat_across_all_presets() {
    let mut manual = String::new();
    manual.push_str(studio_omniray::STUDIO_AND_OMNIRAY_CSS);
    manual.push_str(osd_popovers::OSD_AND_POPOVERS_CSS);
    manual.push_str(stock_controls::STOCK_CONTROLS_CSS);
    manual.push_str(shell_controls::EXTENDED_SHELL_CONTROLS_CSS);
    assert_eq!(DRAWERS_AND_STOCK_CSS, manual);
    assert_eq!(DRAWERS_AND_STOCK_CSS.len(), 14_021);
    assert_eq!(
        DRAWERS_AND_STOCK_CSS.matches("color-mix(").count(),
        3,
        "expected exactly 3 raw color-mix() declarations in drawers_css template"
    );

    let presets = all_presets();
    assert_eq!(presets.len(), 19);

    for preset in presets {
        for mode in [ColorMode::Dark, ColorMode::Light] {
            let theme = preset.resolve(mode, EyeCareMode::Comfort, false);
            let css = generate_shell_gtk4_css(&theme);

            let forbidden = find_gtk416_css_tokens(&css);
            assert!(
                forbidden.is_empty(),
                "preset={} mode={:?} leaked GTK 4.16+/Web CSS tokens: {forbidden:?}",
                preset.id,
                mode
            );
            assert!(
                !css.contains("{{") && !css.contains("}}"),
                "preset={} mode={:?} left unescaped double braces",
                preset.id,
                mode
            );
            assert_eq!(
                find_unresolved_placeholder(&css),
                None,
                "preset={} mode={:?} left unresolved template placeholder",
                preset.id,
                mode
            );
            assert_eq!(
                css.matches('{').count(),
                css.matches('}').count(),
                "preset={} mode={:?} has unbalanced CSS braces",
                preset.id,
                mode
            );
        }
    }
}

#[test]
fn drawers_css_template_and_preset_numeric_tokens_are_finite() {
    assert_eq!(
        find_non_finite_css_token(DRAWERS_AND_STOCK_CSS),
        None,
        "drawers_css template contains a literal non-finite numeric token"
    );
    // Sanity check detector catches non-finite values without falsely matching `infinite`.
    assert!(find_non_finite_css_token("opacity: NaN;").is_some());
    assert!(find_non_finite_css_token("min-height: infpx;").is_some());
    assert!(find_non_finite_css_token("rgba(10, 20, 30, -inf)").is_some());
    assert_eq!(
        find_non_finite_css_token("animation: nd-record-pulse 1800ms ease-in-out infinite;"),
        None
    );

    let non_finite_cases: [(Option<f32>, Option<f32>); 4] = [
        (None, None),
        (Some(f32::NAN), Some(f32::NAN)),
        (Some(f32::INFINITY), Some(f32::NEG_INFINITY)),
        (Some(f32::NEG_INFINITY), Some(f32::INFINITY)),
    ];

    for preset in all_presets() {
        for mode in [ColorMode::Dark, ColorMode::Light] {
            for (opacity_override, font_scale) in non_finite_cases {
                let theme = preset.resolve_with_overrides(
                    mode,
                    EyeCareMode::Comfort,
                    false,
                    opacity_override,
                    font_scale,
                );
                assert!(theme.base_size_px.is_finite());
                assert!(theme.overline_tracking_px.is_finite());
                assert!(theme.elevation.studio_opacity.is_finite());
                assert!(theme.elevation.osd_opacity.is_finite());
                assert!(theme.elevation.shadow_alpha.is_finite());

                let css = generate_shell_gtk4_css(&theme);
                assert_eq!(
                    find_non_finite_css_token(&css),
                    None,
                    "preset={} mode={:?} override=({opacity_override:?},{font_scale:?}) emitted non-finite CSS token",
                    preset.id,
                    mode
                );
            }
        }
    }
}
