//! Unit tests for `niridesk_backdrop::wallpaper` blur guards, triangular dithering,
//! pixel extraction/BGRX conversion, and glass/badge boundary clamps.

use cairo::{Context, Format, ImageSurface, LinearGradient};
use gdk_pixbuf::{Colorspace, Pixbuf};
use niridesk_design::{ColorMode, EyeCareMode, Rgb, default_preset};

use super::super::blur_and_convert::{
    box_blur_rgb_3pass, extract_rgb_tight, pixbuf_rows_to_cairo_bgrx, pixbuf_to_cairo_rgb24,
    soften_wallpaper_pixbuf_to_surface,
};
use super::super::cache::{
    BackdropCache, apply_triangular_dither_rgb24, hash_dither_seed, triangular_dither_delta,
};
use super::{surface_pixels, synthetic_checkerboard_pixbuf};

#[test]
fn dither_blur_and_cache_reject_overflow_and_oversized_targets() {
    let mut px = [0_u8; 8];
    apply_triangular_dither_rgb24(&mut px, 0, 1, 0);
    apply_triangular_dither_rgb24(&mut px, 1, 0, 4);
    apply_triangular_dither_rgb24(&mut px, 2, 1, 4);
    apply_triangular_dither_rgb24(&mut px, usize::MAX, 2, usize::MAX);
    apply_triangular_dither_rgb24(&mut px, 1, usize::MAX, usize::MAX);
    assert_eq!(px, [0_u8; 8]);

    let mut tiny = [7_u8; 12];
    box_blur_rgb_3pass(&mut tiny, usize::MAX, 4, 3);
    assert_eq!(tiny, [7_u8; 12]);

    let pb = synthetic_checkerboard_pixbuf(32, 32);
    assert!(soften_wallpaper_pixbuf_to_surface(&pb, 10_000, 10_000, false).is_err());

    let theme = default_preset().resolve(ColorMode::Dark, EyeCareMode::Standard, false);
    assert!(BackdropCache::build_with_pixbuf(10_000, 10_000, 1.0, &theme, None).is_err());
}

#[test]
fn glass_helpers_guard_non_finite_and_degenerate_inputs() {
    assert_eq!(crate::glass::optical_scale(f64::NAN, f64::NAN), 1.0);
    assert!(crate::glass::optical_scale(1080.0, f64::INFINITY).is_finite());

    let mut theme = default_preset().resolve(ColorMode::Dark, EyeCareMode::Standard, false);
    theme.elevation.deck_opacity = f32::NAN;
    theme.elevation.osd_opacity = f32::INFINITY;
    assert!(crate::glass::glass_surface_alpha(&theme, f64::NAN, false).is_finite());
    assert!(crate::glass::glass_surface_alpha(&theme, f64::INFINITY, true).is_finite());
    assert_eq!(crate::glass::pill_corner_radius(&theme, f64::NAN, 1.0), 0.0);
    assert_eq!(crate::glass::capsule_corner_radius(&theme, -10.0, 2.0), 0.0);
    assert!(crate::glass::control_corner_radius(&theme, 32.0, f64::NAN).is_finite());

    let surf = ImageSurface::create(Format::Rgb24, 64, 64).expect("surface");
    let cr = Context::new(&surf).expect("context");
    crate::glass::set_rgb_alpha(&cr, Rgb::WHITE, f64::NAN);
    let grad = LinearGradient::new(0.0, 0.0, 64.0, 64.0);
    crate::glass::add_stop_rgb(&grad, f64::NAN, Rgb::WHITE, 0.5);
    crate::glass::add_stop_rgb(&grad, 0.5, Rgb::BLACK, f64::NAN);
    crate::glass::rounded_rect(&cr, f64::NAN, 0.0, 20.0, 20.0, 4.0);
    crate::glass::rounded_rect(&cr, 0.0, 0.0, 20.0, 20.0, f64::NAN);
    crate::glass::draw_liquid_glass_specular_rim(&cr, 0.0, 0.0, 0.0, 10.0, 2.0, f64::NAN, true)
        .expect("specular");
    crate::glass::draw_architectural_corner_ticks(&cr, f64::NAN, 64.0, f64::NAN, &theme);
    crate::glass::draw_contrast_scrim_halo(&cr, 32.0, 32.0, f64::NAN, Rgb::BLACK, 0.5)
        .expect("scrim");
    assert!(cr.status().is_ok());
}

#[test]
fn blur_and_backdrop_cache_guard_short_buffers_nan_scale_and_invalid_targets() {
    let mut short = vec![42_u8; 10];
    box_blur_rgb_3pass(&mut short, 10, 10, 3);
    assert!(short.iter().all(|&b| b == 42));

    let pb = synthetic_checkerboard_pixbuf(32, 32);
    assert!(soften_wallpaper_pixbuf_to_surface(&pb, 0, 100, true).is_err());
    assert!(soften_wallpaper_pixbuf_to_surface(&pb, 100, -5, false).is_err());

    let theme = default_preset().resolve(ColorMode::Dark, EyeCareMode::Standard, false);
    let cache = BackdropCache::build_with_pixbuf(64, 64, f64::NAN, &theme, None)
        .expect("NaN scale_factor should fall back cleanly to 1.0");
    assert_eq!(cache.dimensions(), (64, 64));
}

#[test]
fn pixbuf_rows_to_cairo_bgrx_handles_grayscale_rgb_rgba_and_rejects_invalid() {
    assert_eq!(
        pixbuf_rows_to_cairo_bgrx(&[10, 220, 0, 0], 2, 1, 1, 4, 8).unwrap(),
        vec![10, 10, 10, 0xFF, 220, 220, 220, 0xFF]
    );
    assert_eq!(
        pixbuf_rows_to_cairo_bgrx(&[30, 5, 190, 250], 2, 1, 2, 4, 8).unwrap(),
        vec![30, 30, 30, 0xFF, 190, 190, 190, 0xFF]
    );
    assert_eq!(
        pixbuf_rows_to_cairo_bgrx(&[1, 2, 3], 1, 1, 3, 3, 4).unwrap(),
        vec![3, 2, 1, 0xFF]
    );
    assert_eq!(
        pixbuf_rows_to_cairo_bgrx(&[4, 5, 6, 7], 1, 1, 4, 4, 4).unwrap(),
        vec![6, 5, 4, 0xFF]
    );
    assert!(pixbuf_rows_to_cairo_bgrx(&[1], 1, 1, 0, 0, 4).is_err());
    assert!(pixbuf_rows_to_cairo_bgrx(&[1, 2, 3, 4, 5], 1, 1, 5, 5, 4).is_err());
    assert!(pixbuf_rows_to_cairo_bgrx(&[1, 2], 1, 1, 3, 3, 4).is_err());
    assert!(pixbuf_rows_to_cairo_bgrx(&[1, 2, 3], 1, 1, 3, 3, 2).is_err());
}

#[test]
fn triangular_dither_bounds_and_mean() {
    let mut sum = 0.0_f64;
    let mut count = 0_usize;
    for y in 0..32 {
        for x in 0..32 {
            for ch in 0..3 {
                let d = triangular_dither_delta(x, y, ch);
                assert!((-1.5..=1.5).contains(&d), "delta out of bounds: {d}");
                sum += d;
                count += 1;
            }
        }
    }
    let mean = sum / count as f64;
    assert!(mean.abs() < 0.1, "dither mean should be near zero: {mean}");
}

#[test]
fn box_blur_handles_tiny_and_odd_dimensions() {
    let mut tiny = vec![100_u8; 2 * 2 * 3];
    box_blur_rgb_3pass(&mut tiny, 2, 2, 7);
    assert!(tiny.iter().all(|&v| v == 100));

    let mut odd = vec![0_u8; 5 * 7 * 3];
    odd[0] = 255;
    odd[1] = 128;
    odd[2] = 64;
    box_blur_rgb_3pass(&mut odd, 5, 7, 10);
    assert!(odd[0] < 255);
}

#[test]
fn glass_scale_opacity_and_radii_clamp_non_finite_and_extreme_values() {
    assert!((crate::glass::optical_scale(f64::NAN, f64::NAN) - 1.0).abs() < 1e-9);
    assert!((crate::glass::optical_scale(f64::NEG_INFINITY, f64::INFINITY) - 1.0).abs() < 1e-9);
    assert!((crate::glass::optical_scale(f64::INFINITY, 2.0) - 2.0).abs() < 1e-9);
    assert!((crate::glass::optical_scale(0.0, 1.0) - 1.0).abs() < 1e-9);
    assert!((crate::glass::optical_scale(1.0, 1.0) - 1.0).abs() < 1e-9);
    assert!((crate::glass::optical_scale(2_160.0, 1.0) - 1.18).abs() < 1e-9);
    assert!((crate::glass::optical_scale(10_000.0, 10.0) - (4.0 * 1.18)).abs() < 1e-9);
    assert!((crate::glass::optical_scale(1_080.0, 0.1) - (0.75 * 1.18)).abs() < 1e-9);

    let mut theme = default_preset().resolve(ColorMode::Dark, EyeCareMode::Standard, false);
    for bad in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
        theme.font_scale = bad;
        assert!((crate::glass::theme_font_scale(&theme) - 1.0).abs() < 1e-9);
        assert!((crate::glass::hero_font_scale(&theme) - 1.0).abs() < 1e-9);
    }
    theme.font_scale = 0.1;
    assert!((crate::glass::theme_font_scale(&theme) - 0.85).abs() < 1e-9);
    assert!((crate::glass::hero_font_scale(&theme) - 0.88).abs() < 1e-9);
    theme.font_scale = 3.0;
    assert!((crate::glass::theme_font_scale(&theme) - 1.35).abs() < 1e-9);
    assert!((crate::glass::hero_font_scale(&theme) - 1.18).abs() < 1e-9);

    // Dark opacity fallback, clamp floor/ceiling, and non-finite tier scale.
    theme.elevation.niri_blur_enabled = true;
    theme.elevation.deck_opacity = f32::NAN;
    theme.elevation.osd_opacity = f32::INFINITY;
    assert!((crate::glass::glass_surface_alpha(&theme, 1.0, false) - 0.88).abs() < 1e-9);
    assert!((crate::glass::glass_surface_alpha(&theme, -5.0, true) - 0.42).abs() < 1e-9);
    theme.elevation.deck_opacity = 0.1;
    assert!((crate::glass::glass_surface_alpha(&theme, 1.0, false) - 0.65).abs() < 1e-9);
    theme.elevation.deck_opacity = 5.0;
    assert!((crate::glass::glass_surface_alpha(&theme, 10.0, false) - 0.97).abs() < 1e-9);

    // Light + blur disabled lifts alpha cleanly and clamps to 0.97 ceiling.
    let mut light = default_preset().resolve(ColorMode::Light, EyeCareMode::Standard, false);
    light.elevation.niri_blur_enabled = false;
    light.elevation.deck_opacity = f32::NEG_INFINITY;
    assert!(
        (crate::glass::glass_surface_alpha(&light, f64::NEG_INFINITY, false) - 0.97).abs() < 1e-9
    );

    for bad_h in [0.0, -1.0, f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        assert_eq!(crate::glass::pill_corner_radius(&theme, bad_h, 1.0), 0.0);
        assert_eq!(crate::glass::capsule_corner_radius(&theme, bad_h, 1.0), 0.0);
        assert_eq!(crate::glass::control_corner_radius(&theme, bad_h, 1.0), 0.0);
    }
    assert_eq!(crate::glass::pill_corner_radius(&theme, 40.0, -3.0), 0.0);
    assert_eq!(crate::glass::capsule_corner_radius(&theme, 40.0, -3.0), 0.0);
    assert_eq!(crate::glass::control_corner_radius(&theme, 40.0, -3.0), 0.0);
    for non_finite_s in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        assert_eq!(
            crate::glass::pill_corner_radius(&theme, 40.0, non_finite_s),
            crate::glass::pill_corner_radius(&theme, 40.0, 1.0)
        );
        assert_eq!(
            crate::glass::capsule_corner_radius(&theme, 40.0, non_finite_s),
            crate::glass::capsule_corner_radius(&theme, 40.0, 1.0)
        );
        assert_eq!(
            crate::glass::control_corner_radius(&theme, 40.0, non_finite_s),
            crate::glass::control_corner_radius(&theme, 40.0, 1.0)
        );
    }
    let tiny_r = crate::glass::pill_corner_radius(&theme, 1.0, 4.0);
    assert!((0.0..=0.5).contains(&tiny_r), "1px height radius must cap at 0.5: {tiny_r}");
}

#[test]
fn glass_draw_primitives_noop_on_non_finite_and_zero_size_surfaces() {
    let theme = default_preset().resolve(ColorMode::Dark, EyeCareMode::Standard, false);
    let surf = ImageSurface::create(Format::Rgb24, 32, 32).expect("surface");
    {
        let cr = Context::new(&surf).expect("context");
        cr.set_source_rgb(0.2, 0.25, 0.3);
        cr.paint().expect("base fill");
    }
    let baseline = surface_pixels(&surf);

    let cr = Context::new(&surf).expect("context");
    for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY, -0.5, 2.0] {
        crate::glass::set_rgb_alpha(&cr, Rgb::WHITE, bad);
        let grad = LinearGradient::new(0.0, 0.0, 32.0, 32.0);
        crate::glass::add_stop_rgb(&grad, bad, Rgb::WHITE, bad);
    }
    for (x, y, w, h, r) in [
        (0.0, 0.0, 0.0, 0.0, 4.0),
        (0.0, 0.0, -5.0, 10.0, 2.0),
        (f64::NAN, 0.0, 10.0, 10.0, 2.0),
        (0.0, f64::NEG_INFINITY, 10.0, 10.0, 2.0),
        (0.0, 0.0, f64::INFINITY, 10.0, 2.0),
        (0.0, 0.0, 10.0, f64::NAN, 2.0),
    ] {
        crate::glass::rounded_rect(&cr, x, y, w, h, r);
        crate::glass::draw_liquid_glass_specular_rim(&cr, x, y, w, h, r, f64::NEG_INFINITY, false)
            .expect("specular guard");
    }
    for (w, h, s) in [
        (0.0, 0.0, 1.0),
        (10.0, -1.0, 1.0),
        (f64::NAN, 32.0, 1.0),
        (32.0, f64::INFINITY, f64::NAN),
    ] {
        crate::glass::draw_architectural_corner_ticks(&cr, w, h, s, &theme);
    }
    for (cx, cy, rad, alpha) in [
        (f64::NAN, 16.0, 10.0, 0.5),
        (16.0, f64::NEG_INFINITY, 10.0, 0.5),
        (16.0, 16.0, 0.0, 0.5),
        (16.0, 16.0, -4.0, 0.5),
        (16.0, 16.0, f64::INFINITY, 0.5),
        (16.0, 16.0, 10.0, 0.0),
        (16.0, 16.0, 10.0, -0.2),
        (16.0, 16.0, 10.0, f64::NAN),
        (16.0, 16.0, 10.0, f64::INFINITY),
    ] {
        crate::glass::draw_contrast_scrim_halo(&cr, cx, cy, rad, Rgb::BLACK, alpha)
            .expect("scrim guard");
    }
    assert!(cr.status().is_ok());
    drop(cr);
    assert_eq!(surface_pixels(&surf), baseline);

    // 1x1 box with infinite radius/scale clamps cleanly and renders without poisoning Cairo.
    let cr_tiny = Context::new(&surf).expect("context");
    crate::glass::rounded_rect(&cr_tiny, 0.0, 0.0, 1.0, 1.0, f64::INFINITY);
    crate::glass::draw_liquid_glass_specular_rim(
        &cr_tiny,
        0.0,
        0.0,
        1.0,
        1.0,
        f64::INFINITY,
        f64::NEG_INFINITY,
        false,
    )
    .expect("1x1 specular rim");
    assert!(cr_tiny.status().is_ok());
}

#[test]
fn extract_dither_blur_and_bgrx_respect_stride_padding_and_extremes() {
    // Padded RGB rowstride (8 bytes per row for width 2) and 1x1 RGBA alpha stripping.
    let rgb_padded = vec![
        10, 20, 30, 40, 50, 60, 0xEE, 0xFF, // row 0
        70, 80, 90, 100, 110, 120, 0xDD, 0xCC, // row 1
    ];
    let rgb_pb = Pixbuf::from_bytes(
        &glib::Bytes::from_owned(rgb_padded),
        Colorspace::Rgb,
        false,
        8,
        2,
        2,
        8,
    );
    assert_eq!(
        extract_rgb_tight(&rgb_pb),
        vec![10, 20, 30, 40, 50, 60, 70, 80, 90, 100, 110, 120]
    );
    let rgba_pb = Pixbuf::from_bytes(
        &glib::Bytes::from_owned(vec![11, 22, 33, 44]),
        Colorspace::Rgb,
        true,
        8,
        1,
        1,
        4,
    );
    assert_eq!(extract_rgb_tight(&rgba_pb), vec![11, 22, 33]);
    let surf_1x1 = pixbuf_to_cairo_rgb24(&rgba_pb).expect("1x1 RGBA conversion");
    assert_eq!((surf_1x1.width(), surf_1x1.height()), (1, 1));

    // Padded BGRX destination & source strides leave trailing padding bytes zeroed.
    let bgrx = pixbuf_rows_to_cairo_bgrx(&[1, 2, 3, 0xAA, 4, 5, 6, 0xBB], 1, 2, 3, 4, 8)
        .expect("padded bgrx");
    assert_eq!(
        bgrx,
        vec![
            3, 2, 1, 0xFF, 0, 0, 0, 0, // row 0 + 4-byte pad
            6, 5, 4, 0xFF, 0, 0, 0, 0, // row 1 + 4-byte pad
        ]
    );
    assert!(pixbuf_rows_to_cairo_bgrx(&[1, 2, 3], usize::MAX, 1, 3, 3, 4).is_err());
    assert!(pixbuf_rows_to_cairo_bgrx(&[1, 2, 3], 1, 2, 3, usize::MAX, 4).is_err());

    // Dithering preserves the unused top byte lane and trailing rowstride padding bytes.
    let mut padded = vec![0x5A_u8; 2 * 12];
    let px0 = 0xAA10_2030_u32.to_ne_bytes();
    let px1 = 0xAA40_5060_u32.to_ne_bytes();
    padded[0..4].copy_from_slice(&px0);
    padded[4..8].copy_from_slice(&px1);
    padded[12..16].copy_from_slice(&px0);
    padded[16..20].copy_from_slice(&px1);
    apply_triangular_dither_rgb24(&mut padded, 2, 2, 12);
    assert_eq!(&padded[8..12], &[0x5A; 4]);
    assert_eq!(&padded[20..24], &[0x5A; 4]);
    for off in [0, 4, 12, 16] {
        let out = u32::from_ne_bytes([padded[off], padded[off + 1], padded[off + 2], padded[off + 3]]);
        assert_eq!(out & 0xFF00_0000, 0xAA00_0000);
    }

    // Dither hash is deterministic and sensitive to coordinates and channels.
    assert_eq!(hash_dither_seed(3, 7, 1), hash_dither_seed(3, 7, 1));
    assert_ne!(hash_dither_seed(0, 0, 0), hash_dither_seed(1, 0, 0));
    assert_ne!(hash_dither_seed(0, 0, 0), hash_dither_seed(0, 1, 0));
    assert_ne!(hash_dither_seed(0, 0, 0), hash_dither_seed(0, 0, 1));

    // Box blur no-ops on radius 0 and 1px axes, and handles usize::MAX radius safely.
    let mut strip = vec![9_u8; 10 * 3];
    box_blur_rgb_3pass(&mut strip, 10, 1, 3);
    box_blur_rgb_3pass(&mut strip, 1, 10, 3);
    assert!(strip.iter().all(|&b| b == 9));

    let mut square = vec![77_u8; 3 * 3 * 3];
    box_blur_rgb_3pass(&mut square, 3, 3, 0);
    assert!(square.iter().all(|&b| b == 77));
    box_blur_rgb_3pass(&mut square, 3, 3, usize::MAX);
    assert!(square.iter().all(|&b| b == 77));
}

#[test]
fn glass_and_battery_badge_extreme_clamp_boundaries() {
    let theme = default_preset().resolve(ColorMode::Dark, EyeCareMode::Standard, false);
    for box_h in [-10.0, 0.0, f64::NAN, f64::NEG_INFINITY, f64::INFINITY] {
        for s in [-2.0, 0.0, 1.0, f64::NAN, f64::INFINITY, f64::MAX] {
            assert_eq!(crate::glass::pill_corner_radius(&theme, box_h, s), 0.0);
            assert_eq!(crate::glass::capsule_corner_radius(&theme, box_h, s), 0.0);
            assert_eq!(crate::glass::control_corner_radius(&theme, box_h, s), 0.0);
        }
    }
    let subnormal_h = f64::from_bits(1);
    for s in [1.0, f64::MAX] {
        let r = crate::glass::pill_corner_radius(&theme, subnormal_h, s);
        assert!(r.is_finite() && r >= 0.0 && r <= (subnormal_h * 0.5).max(0.0));
    }

    let surf = ImageSurface::create(Format::Rgb24, 64, 64).expect("surface");
    let cr = Context::new(&surf).expect("context");
    for (w, h, r) in [
        (subnormal_h, subnormal_h, 1.0),
        (1.0, -1.0, 2.0),
        (0.5, 0.5, f64::NAN),
        (10.0, 10.0, -5.0),
    ] {
        crate::glass::rounded_rect(&cr, 0.0, 0.0, w, h, r);
    }
    for percent in [0_u8, 1, 100, 255] {
        let spec = crate::text_and_badges::BatteryBadgeSpec {
            label: format!("{percent}%"),
            percent,
            charging: percent == 1,
            full: percent >= 100,
            low: percent <= 1,
        };
        for (w, s) in [
            (-10.0, 1.0),
            (0.0, 1.0),
            (1.0, 0.01),
            (64.0, 99.0),
            (64.0, f64::NEG_INFINITY),
            (64.0, f64::INFINITY),
            (64.0, f64::NAN),
        ] {
            let (bx, cy) = crate::text_and_badges::draw_battery_badge(
                &cr, w, s, &theme, "Sans", &spec,
            )
            .expect("battery badge boundary");
            assert!(bx.is_finite() && cy.is_finite());
        }
    }
    assert!(cr.status().is_ok());
}
