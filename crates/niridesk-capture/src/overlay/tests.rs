//! Unit tests for `niridesk_capture::overlay` (copy purity, scrim polarity, geometry, magnifier helpers).

use super::canvas_render::{
    backdrop_scrim_rgba, draw_centered_top_pill, draw_corner_handles, draw_hud_pill,
};
use super::copy::*;
use super::magnifier::draw_magnifier_loupe;
use crate::annotations::{Point, Rgba};
use crate::niri_snap::RectF;
use crate::theme::CaptureTheme;
use cairo::Context;
use niridesk_design::{CornerProfile, UiLocale};
use niridesk_wayland::CapturedFrame;

    use cairo::{Format, ImageSurface};
    use niridesk_design::{
        ColorMode, EyeCareMode, default_preset, validate_single_language_copy,
    };
    use niridesk_wayland::{OutputTransform, ShmPixelFormat};

    #[test]
    fn every_capture_ui_string_passes_strict_single_language_copy_validator() {
        for locale in UiLocale::ALL {
            for copy in collect_capture_ui_copy(locale) {
                assert_eq!(
                    validate_single_language_copy(locale, &copy),
                    Ok(()),
                    "capture UI string {copy:?} violated strict {locale:?} single-language policy"
                );
            }
        }
    }

    #[test]
    fn pango_hud_pills_loupe_scrim_and_corner_handles_render_cleanly_across_modes_and_profiles() {
        let frame = CapturedFrame {
            width: 320,
            height: 200,
            rgba: vec![96_u8; 320 * 200 * 4],
            logical_x: 0,
            logical_y: 0,
            logical_width: 320,
            logical_height: 200,
            scale: 1.0,
            output_name: Some("DP-1".into()),
            source_format: ShmPixelFormat::Xrgb8888,
            y_inverted: false,
            transform: OutputTransform::Normal,
        };

        let dark_theme = default_preset().resolve(ColorMode::Dark, EyeCareMode::Comfort, false);
        let light_theme = default_preset().resolve(ColorMode::Light, EyeCareMode::Comfort, false);
        let (dr, dg, db, da) = backdrop_scrim_rgba(&dark_theme, false);
        let (lr, lg, lb, la) = backdrop_scrim_rgba(&light_theme, false);
        assert!(
            (lr + lg + lb) > (dr + dg + db) && la < da,
            "Light-mode scrim must be lighter and softer than Dark-mode veil"
        );

        for mode in ColorMode::ALL {
            for profile in CornerProfile::ALL {
                for locale in UiLocale::ALL {
                    let theme = default_preset()
                        .resolve_with_overrides(mode, EyeCareMode::Comfort, false, Some(0.86), Some(1.15))
                        .with_corner_profile(profile);
                    let ct = CaptureTheme { theme, locale };
                    let surface = ImageSurface::create(Format::ARgb32, 640, 360).unwrap();
                    let cr = Context::new(&surface).unwrap();

                    draw_corner_handles(
                        &cr,
                        RectF::new(80.0, 60.0, 240.0, 160.0),
                        Rgba::from_design_rgb(ct.theme.roles.accent),
                        profile,
                        mode.is_dark(),
                    )
                    .unwrap();
                    draw_centered_top_pill(
                        &cr,
                        640.0,
                        selecting_mode_badge(locale, true, false),
                        &ct,
                    )
                    .unwrap();
                    draw_hud_pill(
                        &cr,
                        80.0,
                        24.0,
                        640.0,
                        &format_selection_hud_text(Some("代码编辑器"), 240, 160, 300, 200),
                        &ct,
                    )
                    .unwrap();
                    draw_magnifier_loupe(
                        &cr,
                        &frame,
                        Point::new(160.0, 100.0),
                        640.0,
                        360.0,
                        &ct,
                    )
                    .unwrap();
                    drop(cr);
                    surface.flush();
                }
            }
        }
    }

    #[test]
    fn magnifier_loupe_skips_zero_short_and_non_finite_inputs() {
        let mut theme = default_preset().resolve(ColorMode::Dark, EyeCareMode::Comfort, false);
        theme.font_scale = f32::NAN;
        let ct = CaptureTheme {
            theme,
            locale: UiLocale::EnUs,
        };
        let surface = ImageSurface::create(Format::ARgb32, 64, 64).unwrap();
        let cr = Context::new(&surface).unwrap();

        let make_frame = |w: u32, h: u32, rgba: Vec<u8>| CapturedFrame {
            width: w,
            height: h,
            rgba,
            logical_x: 0,
            logical_y: 0,
            logical_width: w,
            logical_height: h,
            scale: 1.0,
            output_name: Some("DP-1".into()),
            source_format: ShmPixelFormat::Xrgb8888,
            y_inverted: false,
            transform: OutputTransform::Normal,
        };

        let zero_w = make_frame(0, 10, Vec::new());
        let zero_h = make_frame(10, 0, Vec::new());
        let short_buf = make_frame(4, 4, vec![0_u8; 8]);
        let valid = make_frame(4, 4, vec![96_u8; 4 * 4 * 4]);

        draw_magnifier_loupe(&cr, &zero_w, Point::new(0.0, 0.0), 100.0, 100.0, &ct).unwrap();
        draw_magnifier_loupe(&cr, &zero_h, Point::new(0.0, 0.0), 100.0, 100.0, &ct).unwrap();
        draw_magnifier_loupe(&cr, &short_buf, Point::new(1.0, 1.0), 100.0, 100.0, &ct).unwrap();
        draw_magnifier_loupe(&cr, &valid, Point::new(f64::NAN, 1.0), 100.0, 100.0, &ct).unwrap();
        draw_magnifier_loupe(&cr, &valid, Point::new(1.0, 1.0), 0.0, 100.0, &ct).unwrap();
        draw_magnifier_loupe(&cr, &valid, Point::new(1.0, 1.0), 100.0, f64::NAN, &ct).unwrap();
        // Valid frame with NaN font_scale must still render cleanly without panicking.
        draw_magnifier_loupe(&cr, &valid, Point::new(10.0, 10.0), 100.0, 100.0, &ct).unwrap();

        drop(cr);
        surface.flush();
    }
