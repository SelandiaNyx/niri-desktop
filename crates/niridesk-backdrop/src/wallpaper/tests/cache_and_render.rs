//! Unit tests for `niridesk_backdrop::wallpaper` pixbuf loading bounds,
//! `BackdropCache` construction, degenerate viewports, and offscreen render regressions.

use cairo::{Context, Format, ImageSurface};
use niridesk_design::{ColorMode, EyeCareMode, Rgb, default_preset};

use super::super::blur_and_convert::soften_wallpaper_pixbuf_to_surface;
use super::super::cache::{
    BackdropCache, BackdropGradientSpec, MAX_BACKDROP_IMAGE_BYTES, MAX_BACKDROP_PIXELS,
    is_valid_pixel_count, load_wallpaper_pixbuf,
};
use super::{surface_pixels, synthetic_checkerboard_pixbuf};

#[test]
fn load_wallpaper_pixbuf_rejects_directories_missing_and_non_image_files() {
    const { assert!(MAX_BACKDROP_IMAGE_BYTES >= 32 * 1024 * 1024) };
    const { assert!(MAX_BACKDROP_PIXELS >= 33_177_600) };

    let dir = std::env::temp_dir().join(format!("niridesk-backdrop-guard-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();

    assert!(load_wallpaper_pixbuf(&dir.join("missing.png")).is_err());
    assert!(load_wallpaper_pixbuf(&dir).is_err());

    let corrupt = dir.join("corrupt.png");
    std::fs::write(&corrupt, b"not an image at all").unwrap();
    assert!(load_wallpaper_pixbuf(&corrupt).is_err());

    let empty = dir.join("empty.png");
    std::fs::write(&empty, b"").unwrap();
    assert!(load_wallpaper_pixbuf(&empty).is_err());

    let png_bomb = dir.join("bomb.png");
    std::fs::write(
        &png_bomb,
        b"\x89PNG\r\n\x1a\n\x00\x00\x00\rIHDR\x00\x00\x4e\x20\x00\x00\x4e\x20\x08\x02\x00\x00\x00",
    )
    .unwrap();
    let bomb_err = load_wallpaper_pixbuf(&png_bomb).unwrap_err();
    assert!(bomb_err.contains("64 MP"), "unexpected error: {bomb_err}");

    let pgm_valid = dir.join("valid.pgm");
    std::fs::write(&pgm_valid, b"P5\n2 2\n255\n\x10\x80\xc0\xff").unwrap();
    let pb = load_wallpaper_pixbuf(&pgm_valid).expect("valid PGM should decode");
    assert_eq!((pb.width(), pb.height()), (2, 2));

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn backdrop_cache_builds_non_degenerate_surface_without_wayland() {
    let theme = default_preset().resolve(ColorMode::Dark, EyeCareMode::Standard, false);
    let cache = BackdropCache::build_with_pixbuf(320, 180, 1.0, &theme, None)
        .expect("backdrop should build offscreen");
    assert_eq!(cache.dimensions(), (320, 180));
    let mut copy = ImageSurface::create(Format::Rgb24, 320, 180).expect("copy surface");
    let cr = Context::new(&copy).expect("context");
    cr.set_source_surface(cache.surface(), 0.0, 0.0).expect("source");
    cr.paint().expect("paint");
    drop(cr);
    copy.flush();
    let data = copy.data().expect("surface pixels readable");
    let first = data[0];
    assert!(
        data.iter().any(|&b| b != first),
        "backdrop frame must not be a uniform solid color"
    );
}

#[test]
fn headless_offscreen_render_regression_determinism_spec_delta_and_text() {
    let pb = synthetic_checkerboard_pixbuf(64, 64);

    for mode in [ColorMode::Dark, ColorMode::Light] {
        let theme = default_preset().resolve(mode, EyeCareMode::Standard, false);
        let a = BackdropCache::build_with_pixbuf_and_spec(
            320,
            180,
            1.0,
            &theme,
            Some(&pb),
            BackdropGradientSpec::default(),
        )
        .expect("build a");
        let b = BackdropCache::build_with_pixbuf_and_spec(
            320,
            180,
            1.0,
            &theme,
            Some(&pb),
            BackdropGradientSpec::default(),
        )
        .expect("build b");
        let px_a = surface_pixels(a.surface());
        let px_b = surface_pixels(b.surface());
        assert_eq!(px_a, px_b, "identical inputs must render identically ({mode:?})");
        let first = px_a[0];
        assert!(
            px_a.iter().any(|&v| v != first),
            "wallpaper-backed backdrop must not collapse to a solid color ({mode:?})"
        );
        let mean: f64 = px_a.iter().map(|&v| f64::from(v)).sum::<f64>() / px_a.len() as f64;
        assert!(
            (4.0..=251.0).contains(&mean),
            "backdrop luminance mean out of safe range ({mode:?}): {mean}"
        );
    }

    let dark_theme = default_preset().resolve(ColorMode::Dark, EyeCareMode::Standard, false);
    let lock_bg = BackdropCache::build_with_pixbuf_and_spec(
        320,
        180,
        1.0,
        &dark_theme,
        None,
        BackdropGradientSpec::default(),
    )
    .expect("lock gradient");
    let greeter_bg = BackdropCache::build_with_pixbuf_and_spec(
        320,
        180,
        1.0,
        &dark_theme,
        None,
        BackdropGradientSpec::GREETER,
    )
    .expect("greeter gradient");
    let lock_px = surface_pixels(lock_bg.surface());
    let greeter_px = surface_pixels(greeter_bg.surface());
    let delta_pixels = lock_px
        .iter()
        .zip(greeter_px.iter())
        .filter(|(a, b)| a != b)
        .count();
    assert!(
        delta_pixels > 1000,
        "lock default vs GREETER fallback gradient should differ meaningfully (delta={delta_pixels})"
    );

    let plain = ImageSurface::create(Format::Rgb24, 320, 180).expect("plain");
    {
        let cr = Context::new(&plain).expect("cr");
        cr.set_source_rgb(0.12, 0.14, 0.18);
        cr.paint().expect("paint bg");
    }
    let plain_px = surface_pixels(&plain);

    let overlaid = ImageSurface::create(Format::Rgb24, 320, 180).expect("overlaid");
    {
        let cr = Context::new(&overlaid).expect("cr");
        cr.set_source_rgb(0.12, 0.14, 0.18);
        cr.paint().expect("paint bg");
        crate::glass::draw_contrast_scrim_halo(&cr, 160.0, 90.0, 90.0, Rgb::new(0, 0, 0), 0.55)
            .expect("scrim halo");
        let (tw, th) = crate::text_and_badges::draw_centered_text(
            &cr,
            160.0,
            70.0,
            "12:34",
            "sans-serif",
            36.0,
            pango::Weight::Semibold,
            true,
            0.0,
            Rgb::new(240, 246, 252),
            1.0,
            0.45,
            true,
        );
        assert!(tw > 10.0 && th > 10.0, "text layout size too small: {tw}x{th}");
    }
    let overlaid_px = surface_pixels(&overlaid);
    let changed = plain_px
        .iter()
        .zip(overlaid_px.iter())
        .filter(|(a, b)| a != b)
        .count();
    assert!(
        changed > 500,
        "scrim halo + centered text must visibly alter offscreen buffer (changed={changed})"
    );
}

#[test]
fn pixel_count_and_png_ihdr_reject_zero_negative_and_overflow_dims() {
    assert!(is_valid_pixel_count(1, 1));
    assert!(is_valid_pixel_count(8_000, 8_000));
    assert!(is_valid_pixel_count(64_000_000, 1));
    assert!(!is_valid_pixel_count(0, 0));
    assert!(!is_valid_pixel_count(0, 1));
    assert!(!is_valid_pixel_count(1, 0));
    assert!(!is_valid_pixel_count(-1, 64));
    assert!(!is_valid_pixel_count(64, -1));
    assert!(!is_valid_pixel_count(i32::MIN, 1));
    assert!(!is_valid_pixel_count(i32::MAX, i32::MAX));
    assert!(!is_valid_pixel_count(8_001, 8_000));
    assert!(!is_valid_pixel_count(64_000_001, 1));

    let dir = std::env::temp_dir().join(format!("niridesk-backdrop-edge-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();

    for (name, w, h) in [
        ("zero_w.png", 0_u32, 16_u32),
        ("zero_h.png", 16_u32, 0_u32),
        ("overflow.png", u32::MAX, u32::MAX),
    ] {
        let mut png = Vec::from(&b"\x89PNG\r\n\x1a\n\x00\x00\x00\rIHDR"[..]);
        png.extend_from_slice(&w.to_be_bytes());
        png.extend_from_slice(&h.to_be_bytes());
        png.extend_from_slice(&[8, 2, 0, 0, 0]);
        let path = dir.join(name);
        std::fs::write(&path, &png).unwrap();
        let err = load_wallpaper_pixbuf(&path).unwrap_err();
        assert!(err.contains("64 MP"), "unexpected error for {name}: {err}");
    }

    let pgm_1x1 = dir.join("one_by_one.pgm");
    std::fs::write(&pgm_1x1, b"P5\n1 1\n255\n\x7f").unwrap();
    let pb = load_wallpaper_pixbuf(&pgm_1x1).expect("1x1 PGM should decode");
    assert_eq!((pb.width(), pb.height()), (1, 1));

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn degenerate_viewports_and_extreme_aspect_ratios_render_safely() {
    let theme = default_preset().resolve(ColorMode::Dark, EyeCareMode::Standard, false);
    for (w, h) in [(0, 0), (0, 1), (1, 0), (-1, 10), (10, -1), (8_001, 8_000)] {
        assert!(matches!(
            BackdropCache::build_with_pixbuf(w, h, 1.0, &theme, None),
            Err(crate::RenderError::InvalidDimensions { width, height }) if width == w && height == h
        ));
    }

    // Non-finite scale_factor must collapse identically to 1.0; out-of-range clamps to [0.75, 4.0].
    let ref_one = BackdropCache::build_with_pixbuf(64, 64, 1.0, &theme, None).expect("scale 1.0");
    let px_one = surface_pixels(ref_one.surface());
    for non_finite in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        let built =
            BackdropCache::build_with_pixbuf(64, 64, non_finite, &theme, None).expect("non-finite");
        assert_eq!(surface_pixels(built.surface()), px_one);
    }
    let ref_min = BackdropCache::build_with_pixbuf(64, 64, 0.75, &theme, None).expect("scale 0.75");
    let ref_zero = BackdropCache::build_with_pixbuf(64, 64, 0.0, &theme, None).expect("scale 0.0");
    let ref_neg = BackdropCache::build_with_pixbuf(64, 64, -5.0, &theme, None).expect("scale -5.0");
    assert_eq!(surface_pixels(ref_zero.surface()), surface_pixels(ref_min.surface()));
    assert_eq!(surface_pixels(ref_neg.surface()), surface_pixels(ref_min.surface()));
    let ref_max = BackdropCache::build_with_pixbuf(64, 64, 4.0, &theme, None).expect("scale 4.0");
    let ref_huge = BackdropCache::build_with_pixbuf(64, 64, 99.0, &theme, None).expect("scale 99.0");
    assert_eq!(surface_pixels(ref_huge.surface()), surface_pixels(ref_max.surface()));

    let src_1x1 = synthetic_checkerboard_pixbuf(1, 1);
    let src_tall = synthetic_checkerboard_pixbuf(1, 64);
    let src_wide = synthetic_checkerboard_pixbuf(64, 1);
    for (src, tw, th, blur) in [
        (&src_1x1, 1, 1, false),
        (&src_1x1, 1, 1, true),
        (&src_tall, 512, 1, false),
        (&src_tall, 512, 1, true),
        (&src_wide, 1, 512, false),
        (&src_wide, 1, 512, true),
    ] {
        let surf = soften_wallpaper_pixbuf_to_surface(src, tw, th, blur)
            .expect("extreme aspect soften should succeed");
        assert_eq!((surf.width(), surf.height()), (tw, th));
        let px = surface_pixels(&surf);
        assert!(!px.is_empty());
    }

    for (w, h) in [(1, 1), (1, 128), (128, 1)] {
        let built = BackdropCache::build_with_pixbuf(w, h, f64::NAN, &theme, Some(&src_tall))
            .expect("degenerate backdrop cache");
        assert_eq!(built.dimensions(), (w, h));
    }

    // Blurred vs unblurred wallpaper paths differ due to box blur and readability veil lift.
    let pb = synthetic_checkerboard_pixbuf(64, 64);
    let mut unblurred = theme.clone();
    unblurred.elevation.niri_blur_enabled = false;
    let c_blur = BackdropCache::build_with_pixbuf(128, 72, 1.0, &theme, Some(&pb)).expect("blur");
    let c_crisp =
        BackdropCache::build_with_pixbuf(128, 72, 1.0, &unblurred, Some(&pb)).expect("crisp");
    assert_ne!(surface_pixels(c_blur.surface()), surface_pixels(c_crisp.surface()));

    let bad_spec = BackdropGradientSpec {
        accent_mix_dark: f64::NAN,
        accent_mix_light: f64::INFINITY,
        secondary_mix_dark: f64::NEG_INFINITY,
        secondary_mix_light: 5.0,
    };
    let c_spec = BackdropCache::build_with_pixbuf_and_spec(32, 32, 1.0, &theme, None, bad_spec)
        .expect("non-finite gradient spec should not fail");
    assert_eq!(c_spec.dimensions(), (32, 32));
}
