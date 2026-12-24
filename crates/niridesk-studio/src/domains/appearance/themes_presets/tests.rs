//! Unit tests for WCAG tier badges and non-finite slider clamping in `themes_presets`.
//!
//! - **Owns**: Offline pure-logic tests without requiring a live GTK display.
//! - **Does NOT own**: Cairo pixel assertions or live theme writes.

use niridesk_ipc::UiLocale;

use super::super::format_wcag_contrast_badge;
use super::clamp_slider_pct;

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
