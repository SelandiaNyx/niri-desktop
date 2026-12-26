//! Unit tests for `dynamic_remix/` pixel decoding, contrast shield formatting, and seed fallbacks.

use niridesk_design::{ContrastShieldReport, ContrastTierMetric, Rgb};
use niridesk_ipc::UiLocale;

use super::decode_and_metrics::{
    DEFAULT_FALLBACK_SEEDS, clamp_metric_non_neg, format_contrast_shield_badge_from_report,
    format_tier_metric_text, normalized_five_seeds, pixbuf_channels_to_rgba,
};

#[test]
fn pixbuf_channels_to_rgba_handles_grayscale_gray_alpha_rgb_rgba_and_rejects_invalid() {
    // 1-channel grayscale with rowstride padding (2x2 image, stride 4)
    let gray = [10u8, 200, 0, 0, 50, 255, 0, 0];
    assert_eq!(
        pixbuf_channels_to_rgba(&gray, 2, 2, 1, 4),
        Some(vec![
            10, 10, 10, 255, 200, 200, 200, 255, 50, 50, 50, 255, 255, 255, 255, 255,
        ])
    );

    // 2-channel gray+alpha (2x1 image, stride 4)
    let gray_alpha = [42u8, 128, 250, 0];
    assert_eq!(
        pixbuf_channels_to_rgba(&gray_alpha, 2, 1, 2, 4),
        Some(vec![42, 42, 42, 128, 250, 250, 250, 0])
    );

    // 3-channel RGB (1x1 image)
    assert_eq!(
        pixbuf_channels_to_rgba(&[1, 2, 3], 1, 1, 3, 3),
        Some(vec![1, 2, 3, 255])
    );

    // 4-channel RGBA (1x1 image)
    assert_eq!(
        pixbuf_channels_to_rgba(&[4, 5, 6, 7], 1, 1, 4, 4),
        Some(vec![4, 5, 6, 7])
    );

    // Invalid dimensions, channel counts, rowstride, or truncated buffer
    assert_eq!(pixbuf_channels_to_rgba(&[], 0, 1, 3, 0), None);
    assert_eq!(pixbuf_channels_to_rgba(&[], 1, 0, 3, 3), None);
    assert_eq!(pixbuf_channels_to_rgba(&[1, 2], 1, 1, 0, 0), None);
    assert_eq!(pixbuf_channels_to_rgba(&[1, 2, 3, 4, 5], 1, 1, 5, 5), None);
    assert_eq!(pixbuf_channels_to_rgba(&[1, 2, 3], 2, 1, 3, 3), None);
    assert_eq!(pixbuf_channels_to_rgba(&[1, 2], 1, 1, 3, 3), None);
}

#[test]
fn contrast_shield_formatting_and_seed_normalization_preserve_fallbacks() {
    let metric = |surface_name: &'static str, wcag_ratio, apca_abs_lc, passes_aaa| {
        ContrastTierMetric {
            surface_name,
            wcag_ratio,
            apca_abs_lc,
            passes_aa: wcag_ratio >= 4.5,
            passes_aaa,
        }
    };

    let aaa = ContrastShieldReport {
        background: metric("bg", 12.0, 96.0, true),
        surface_card: metric("card", 8.4, 82.0, true),
        surface_high: metric("high", 7.5, 76.0, true),
        min_wcag_ratio: 7.5,
        min_apca_abs_lc: 76.0,
        all_pass_aa: true,
        all_pass_aaa: true,
    };
    assert_eq!(
        format_contrast_shield_badge_from_report(&aaa, UiLocale::EnUs),
        "WCAG AAA 8.4:1 · APCA Lc 82"
    );
    assert_eq!(
        format_tier_metric_text("Bg", 12.0, 96.2, true),
        "Bg AAA 12.0:1 · Lc 96"
    );

    let low = ContrastShieldReport {
        background: metric("bg", 3.1, 34.0, false),
        surface_card: metric("card", 3.2, 35.0, false),
        surface_high: metric("high", 3.0, 32.0, false),
        min_wcag_ratio: 3.0,
        min_apca_abs_lc: 32.0,
        all_pass_aa: false,
        all_pass_aaa: false,
    };
    assert_eq!(
        format_contrast_shield_badge_from_report(&low, UiLocale::ZhCn),
        "对比度偏低 3.2:1 · APCA Lc 35"
    );
    assert_eq!(
        format_contrast_shield_badge_from_report(&low, UiLocale::EnUs),
        "Low Contrast 3.2:1 · APCA Lc 35"
    );

    let seeds = normalized_five_seeds(&["#112233".to_string(), "not-a-color".to_string()]);
    assert_eq!(seeds[0], Rgb::hex("#112233"));
    assert_eq!(seeds[1], Rgb::hex(DEFAULT_FALLBACK_SEEDS[1]));
    assert_eq!(seeds[4], Rgb::hex(DEFAULT_FALLBACK_SEEDS[4]));
}

#[test]
fn clamp_metric_non_neg_guards_invalid_bounds_and_non_finite_values() {
    assert_eq!(clamp_metric_non_neg(7.5, 21.0), 7.5);
    assert_eq!(clamp_metric_non_neg(-3.0, 21.0), 0.0);
    assert_eq!(clamp_metric_non_neg(99.0, 21.0), 21.0);
    assert_eq!(clamp_metric_non_neg(f64::NAN, 21.0), 0.0);
    assert_eq!(clamp_metric_non_neg(f64::INFINITY, 21.0), 0.0);
    assert_eq!(clamp_metric_non_neg(5.0, -1.0), 0.0);
    assert_eq!(clamp_metric_non_neg(5.0, 0.0), 0.0);
    assert_eq!(clamp_metric_non_neg(5.0, f64::NAN), 0.0);
    assert_eq!(clamp_metric_non_neg(5.0, f64::INFINITY), 0.0);
    assert_eq!(
        format_tier_metric_text("Bg", f64::NAN, f64::INFINITY, false),
        "Bg AA 0.0:1 · Lc 0"
    );
}
