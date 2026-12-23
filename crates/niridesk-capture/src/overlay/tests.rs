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
