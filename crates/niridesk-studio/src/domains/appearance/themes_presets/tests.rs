//! Unit tests for WCAG tier badges and non-finite slider clamping in `themes_presets`.
//!
//! - **Owns**: Offline pure-logic tests without requiring a live GTK display.
//! - **Does NOT own**: Cairo pixel assertions or live theme writes.

use niridesk_ipc::UiLocale;

use super::super::format_wcag_contrast_badge;
use super::{
    FONT_SCALE_PCT_DEFAULT, FONT_SCALE_PCT_MAX, FONT_SCALE_PCT_MIN, OPACITY_PCT_DEFAULT,
    OPACITY_PCT_MAX, OPACITY_PCT_MIN, clamp_slider_pct, font_scale_from_slider,
    opacity_ratio_from_slider,
};

#[test]
fn wcag_tier_badge_reports_aaa_aa_and_low_contrast() {
    assert_eq!(
        format_wcag_contrast_badge(12.4, UiLocale::EnUs),
        "WCAG AAA 12.4:1"
    );
    assert_eq!(
        format_wcag_contrast_badge(5.2, UiLocale::EnUs),
        "WCAG AA 5.2:1"
    );
    assert_eq!(
        format_wcag_contrast_badge(3.1, UiLocale::EnUs),
        "Low Contrast 3.1:1"
    );
    assert_eq!(
        format_wcag_contrast_badge(3.1, UiLocale::ZhCn),
        "对比度偏低 3.1:1"
    );
}

#[test]
fn clamp_slider_pct_guards_bounds_and_non_finite_values() {
    assert_eq!(clamp_slider_pct(f64::NAN, 65.0, 100.0, 95.0), 95.0);
    assert_eq!(clamp_slider_pct(f64::INFINITY, 65.0, 100.0, 95.0), 95.0);
    assert_eq!(clamp_slider_pct(f64::NEG_INFINITY, 85.0, 135.0, 100.0), 100.0);
    assert_eq!(clamp_slider_pct(42.3, 65.0, 100.0, 95.0), 65.0);
    assert_eq!(clamp_slider_pct(149.8, 85.0, 135.0, 100.0), 135.0);
    assert_eq!(clamp_slider_pct(92.6, 65.0, 100.0, 95.0), 93.0);
}

#[test]
fn clamp_slider_pct_handles_swapped_or_non_finite_bounds() {
    assert_eq!(clamp_slider_pct(150.0, 100.0, 65.0, 95.0), 100.0);
    assert_eq!(clamp_slider_pct(40.0, 100.0, 65.0, 95.0), 65.0);
    assert_eq!(clamp_slider_pct(f64::NAN, 100.0, 65.0, f64::NAN), 65.0);
    assert_eq!(clamp_slider_pct(120.0, f64::NAN, 100.0, 50.0), 100.0);
    assert_eq!(clamp_slider_pct(f64::INFINITY, f64::NAN, f64::INFINITY, 50.0), 50.0);
}

#[test]
fn opacity_and_font_scale_helpers_stay_finite_and_bounded() {
    let op_lo = (OPACITY_PCT_MIN as f32) / 100.0;
    let op_hi = (OPACITY_PCT_MAX as f32) / 100.0;
    let op_def = (OPACITY_PCT_DEFAULT as f32) / 100.0;
    assert_eq!(opacity_ratio_from_slider(f64::NAN), op_def);
    assert_eq!(opacity_ratio_from_slider(f64::INFINITY), op_def);
    assert_eq!(opacity_ratio_from_slider(f64::NEG_INFINITY), op_def);
    assert_eq!(opacity_ratio_from_slider(10.0), op_lo);
    assert_eq!(opacity_ratio_from_slider(180.0), op_hi);
    assert!(opacity_ratio_from_slider(91.4).is_finite());

    let fs_lo = (FONT_SCALE_PCT_MIN as f32) / 100.0;
    let fs_hi = (FONT_SCALE_PCT_MAX as f32) / 100.0;
    let fs_def = (FONT_SCALE_PCT_DEFAULT as f32) / 100.0;
    assert_eq!(font_scale_from_slider(f64::NAN), fs_def);
    assert_eq!(font_scale_from_slider(f64::INFINITY), fs_def);
    assert_eq!(font_scale_from_slider(f64::NEG_INFINITY), fs_def);
    assert_eq!(font_scale_from_slider(50.0), fs_lo);
    assert_eq!(font_scale_from_slider(250.0), fs_hi);
    assert!((font_scale_from_slider(114.6) - 1.15).abs() < 1e-6);
}
