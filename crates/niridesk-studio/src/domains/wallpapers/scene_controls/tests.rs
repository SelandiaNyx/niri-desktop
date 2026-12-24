//! Unit tests for `scene_controls` fallback copy, fit labels/tooltips, and strict RGB parsing.

use niridesk_ipc::UiLocale;
use niridesk_sys::WallpaperFitMode;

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
