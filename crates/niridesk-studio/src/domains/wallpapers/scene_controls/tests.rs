//! Unit tests for `scene_controls` fallback copy, fit labels/tooltips, strict RGB parsing,
//! finite-safe display-fit slider clamping, and non-panicking timer slot clearing.

use std::cell::RefCell;

use niridesk_ipc::UiLocale;
use niridesk_sys::WallpaperFitMode;

use super::display_fit_card::{
    ALIGN_PCT_MAX, ALIGN_PCT_MIN, ZOOM_PCT_MAX, ZOOM_PCT_MIN, clamp_align_percent,
    clamp_zoom_percent, take_slot,
};
use super::helpers::{
    format_scene_slider_value, format_signed_percent, parse_lwe_rgb_tuple_strict,
    scene_preview_fallback_notice,
};
use crate::domains::wallpapers::{fit_mode_label, fit_mode_tooltip};

#[test]
fn scene_fallback_fit_copy_and_rgb_parsing_are_strict() {
    for loc in [UiLocale::ZhCn, UiLocale::EnUs] {
        let d_loc = match loc {
            UiLocale::ZhCn => niridesk_design::UiLocale::ZhCn,
            UiLocale::EnUs => niridesk_design::UiLocale::EnUs,
        };
        let notice = scene_preview_fallback_notice(loc);
        assert_eq!(
            niridesk_design::validate_single_language_copy(d_loc, notice),
            Ok(())
        );
        assert!(!notice.contains("paru") && !notice.contains("linux-wallpaperengine-git"));
        for mode in WallpaperFitMode::ALL {
            assert_eq!(
                niridesk_design::validate_single_language_copy(d_loc, fit_mode_label(mode, loc)),
                Ok(())
            );
            assert_eq!(
                niridesk_design::validate_single_language_copy(d_loc, fit_mode_tooltip(mode, loc)),
                Ok(())
            );
        }
    }

    assert!(parse_lwe_rgb_tuple_strict("#39c5bb").is_some());
    assert_eq!(
        parse_lwe_rgb_tuple_strict("0.5 0.5 1.0"),
        Some((0.5, 0.5, 1.0))
    );
    assert_eq!(
        parse_lwe_rgb_tuple_strict("255, 0, 0"),
        Some((1.0, 0.0, 0.0))
    );
    assert_eq!(parse_lwe_rgb_tuple_strict("bad-color"), None);
    assert_eq!(format_scene_slider_value(1.500, 2), "1.5");
    assert_eq!(format_signed_percent(25), "+25%");
}

#[test]
fn align_percent_clamps_rounds_and_rejects_non_finite() {
    assert_eq!(clamp_align_percent(f64::NAN), 0);
    assert_eq!(clamp_align_percent(f64::INFINITY), 0);
    assert_eq!(clamp_align_percent(f64::NEG_INFINITY), 0);
    assert_eq!(clamp_align_percent(-140.7), -100);
    assert_eq!(clamp_align_percent(140.7), 100);
    assert_eq!(clamp_align_percent(24.6), 25);
    assert_eq!(clamp_align_percent(-0.4), 0);
}

#[test]
fn zoom_percent_clamps_rounds_and_rejects_non_finite() {
    assert_eq!(clamp_zoom_percent(f64::NAN), 100);
    assert_eq!(clamp_zoom_percent(f64::INFINITY), 100);
    assert_eq!(clamp_zoom_percent(f64::NEG_INFINITY), 100);
    assert_eq!(clamp_zoom_percent(10.0), 50);
    assert_eq!(clamp_zoom_percent(399.9), 250);
    assert_eq!(clamp_zoom_percent(127.4), 127);
    assert_eq!(clamp_zoom_percent(127.6), 128);
}

#[test]
fn display_fit_normalized_ratios_stay_finite_and_bounded() {
    let inputs = [
        f64::NAN,
        f64::INFINITY,
        f64::NEG_INFINITY,
        -1000.0,
        -100.0,
        -0.5,
        0.0,
        50.0,
        100.0,
        250.0,
        1000.0,
    ];
    for raw in inputs {
        let align = f64::from(clamp_align_percent(raw)) / 100.0;
        let zoom = f64::from(clamp_zoom_percent(raw)) / 100.0;
        assert!(align.is_finite() && (-1.0..=1.0).contains(&align));
        assert!(zoom.is_finite() && (0.5..=2.5).contains(&zoom));
    }
}

#[test]
fn display_fit_bounds_format_clean_signed_percents() {
    assert_eq!(ALIGN_PCT_MIN, -100.0);
    assert_eq!(ALIGN_PCT_MAX, 100.0);
    assert_eq!(ZOOM_PCT_MIN, 50.0);
    assert_eq!(ZOOM_PCT_MAX, 250.0);
    assert_eq!(format_signed_percent(clamp_align_percent(f64::NAN)), "0%");
    assert_eq!(format_signed_percent(clamp_align_percent(120.0)), "+100%");
    assert_eq!(format_signed_percent(clamp_align_percent(-120.0)), "-100%");
}

#[test]
fn take_slot_clears_once_and_skips_active_borrow() {
    let empty: RefCell<Option<u64>> = RefCell::new(None);
    assert_eq!(take_slot(&empty), None);

    let populated: RefCell<Option<u64>> = RefCell::new(Some(42));
    assert_eq!(take_slot(&populated), Some(42));
    assert_eq!(take_slot(&populated), None);

    let borrowed: RefCell<Option<u64>> = RefCell::new(Some(7));
    {
        let _guard = borrowed.borrow_mut();
        assert_eq!(take_slot(&borrowed), None);
    }
    assert_eq!(take_slot(&borrowed), Some(7));
    assert_eq!(take_slot(&borrowed), None);
}
