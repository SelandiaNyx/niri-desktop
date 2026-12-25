//! Unit tests for GTK 4.12 static CSS flattening, color parsing, and premultiplied OKLab mixing.
//!
//! ## What This Module Owns
//! - Regression tests migrated verbatim from the monolithic `css_flatten.rs` covering premultiplied
//!   OKLab mixing, `:root`/`var(--*)`/`color-mix(...)` flattening, unknown-token rejection,
//!   non-ASCII hex guards, nested-paren fallbacks, and non-finite float sanitization.
//!
//! ## What This Module Does NOT Own
//! - Production CSS flattening code or cross-preset stylesheet integration tests (`gtk_css/`).
//!
//! ## Safety & Degradation Boundaries
//! - Pure in-memory tests with zero filesystem or network side effects.

use crate::contrast::Rgb;

use super::color_mix::parse_color_mix_component;
use super::{
    CssFlattenError, find_gtk416_css_tokens, flatten_gtk4_css, format_css_color, mix_oklab_premul,
    parse_css_color,
};

#[test]
fn premul_oklab_mix_with_transparent_preserves_rgb_and_scales_alpha() {
    let red = Rgb::from_hex("#e05252").unwrap();
    let mixed = mix_oklab_premul((red, 1.0), (Rgb::BLACK, 0.0), 0.46, 0.54);
    assert_eq!(mixed, "rgba(224, 82, 82, 0.460)");

    let zero = mix_oklab_premul((red, 1.0), (Rgb::BLACK, 0.0), 0.0, 1.0);
    assert_eq!(zero, "rgba(0, 0, 0, 0.000)");
}

#[test]
fn premul_oklab_mix_with_translucent_border_and_black_matches_spec() {
    let danger = (Rgb::from_hex("#e05252").unwrap(), 1.0);
    let border = parse_css_color("rgba(255, 255, 255, 0.16)").unwrap();
    let mixed = mix_oklab_premul(danger, border, 0.48, 0.52);
    assert!(
        mixed.starts_with("rgba("),
        "expected translucent rgba(), got {mixed}"
    );
    let (rgb, a) = parse_css_color(&mixed).unwrap();
    // Combined alpha = 1.0 * 0.48 + 0.16 * 0.52 = 0.5632
    assert!((a - 0.563).abs() < 0.01, "unexpected alpha {a}");
    assert!(
        rgb.r > rgb.g && rgb.r > rgb.b,
        "should remain distinctly red: {rgb}"
    );

    let accent = (Rgb::from_hex("#39c5bb").unwrap(), 1.0);
    let shaded = mix_oklab_premul(accent, (Rgb::BLACK, 1.0), 0.82, 0.18);
    assert!(
        shaded.starts_with('#'),
        "opaque mix must emit #rrggbb: {shaded}"
    );
    assert_eq!(shaded, accent.0.mix(Rgb::BLACK, 0.18).to_hex());
}

#[test]
fn flatten_resolves_vars_nested_rgba_color_mix_and_strips_root() {
    let tokens = vec![
        ("--nd-accent", "#39c5bb".to_string()),
        ("--nd-border-strong", "rgba(255, 255, 255, 0.16)".to_string()),
    ];
    let input = r#"
:root {
  --nd-accent: #39c5bb;
}
.card {
  border-color: color-mix(in oklab, var(--nd-accent) 48%, var(--nd-border-strong));
  box-shadow: 0 0 0 3px color-mix(in oklab, var(--nd-accent) 22%, transparent), inset 0 1px 0 var(--nd-accent);
}
"#;
    let out = flatten_gtk4_css(input, &tokens).expect("flatten succeeds");
    assert!(
        find_gtk416_css_tokens(&out).is_empty(),
        "residual tokens: {out}"
    );
    assert!(out.contains("rgba(57, 197, 187, 0.220)"));
    assert!(out.contains("inset 0 1px 0 #39c5bb;"));
}

#[test]
fn flatten_rejects_unknown_token_fail_closed() {
    let err = flatten_gtk4_css(".x { color: var(--nd-does-not-exist); }", &[]).unwrap_err();
    assert_eq!(
        err,
        CssFlattenError::UnknownToken("--nd-does-not-exist".to_string())
    );
}

#[test]
fn parse_css_color_rejects_non_ascii_hex_without_panicking() {
    assert_eq!(parse_css_color("#中"), None);
    assert_eq!(parse_css_color("#你好ab"), None);
}

#[test]
fn substitute_css_vars_handles_nested_parentheses_in_fallback() {
    let out = flatten_gtk4_css(".x { color: var(--missing, rgba(0, 0, 0, 0.5)); }", &[])
        .expect("balanced fallback parses");
    assert_eq!(out, ".x { color: rgba(0, 0, 0, 0.5); }");
}

#[test]
fn format_css_color_sanitizes_nan_and_infinities() {
    let accent = Rgb::hex("#39c5bb");
    for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        assert_eq!(format_css_color(accent, bad), "rgba(0, 0, 0, 0.000)");
    }
    assert_eq!(format_css_color(accent, 1.0), "#39c5bb");
    assert_eq!(format_css_color(accent, 0.5), "rgba(57, 197, 187, 0.500)");
}

#[test]
fn mix_oklab_premul_sanitizes_non_finite_weights_and_alphas() {
    let red = Rgb::hex("#e05252");
    let blue = Rgb::hex("#3b82f6");
    for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        // Non-finite weights collapse to 0.0; both non-finite yields transparent black.
        assert_eq!(
            mix_oklab_premul((red, 1.0), (blue, 1.0), bad, bad),
            "rgba(0, 0, 0, 0.000)"
        );
        // Non-finite w1 contributes 0.0 while finite w2=0.5 scales alpha cleanly.
        assert_eq!(
            mix_oklab_premul((red, 1.0), (blue, 1.0), bad, 0.5),
            "rgba(59, 130, 246, 0.500)"
        );
        // Non-finite c1 alpha collapses to 0.0 without leaking NaN/inf.
        let out_a1 = mix_oklab_premul((red, bad), (blue, 1.0), 0.5, 0.5);
        assert_eq!(out_a1, "rgba(59, 130, 246, 0.500)");
        let out_a2 = mix_oklab_premul((red, 1.0), (blue, bad), 0.5, 0.5);
        assert_eq!(out_a2, "rgba(224, 82, 82, 0.500)");
        // Both alphas non-finite collapses cleanly to transparent black.
        assert_eq!(
            mix_oklab_premul((red, bad), (blue, bad), 0.5, 0.5),
            "rgba(0, 0, 0, 0.000)"
        );
    }
}

#[test]
fn parsers_reject_non_finite_floats() {
    assert_eq!(parse_css_color("rgba(255, 0, 0, NaN)"), None);
    assert_eq!(parse_css_color("rgba(NaN, 0, 0, 1)"), None);
    assert_eq!(parse_css_color("rgba(inf, 0, 0, 0.5)"), None);
    assert_eq!(parse_css_color("rgba(100%, 0%, 0%, inf%)"), None);
    assert_eq!(parse_color_mix_component("#ff0000 NaN%"), None);
    assert_eq!(parse_color_mix_component("inf% #0000ff"), None);
    assert_eq!(parse_color_mix_component("#ff0000 -inf%"), None);
}
