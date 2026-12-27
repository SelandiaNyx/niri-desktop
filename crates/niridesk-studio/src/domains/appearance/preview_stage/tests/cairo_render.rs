//! Cairo miniature desktop & lock-screen rendering tests for `preview_stage`.

use niridesk_design::{ColorMode, EyeCareMode, all_presets};
use niridesk_ipc::{DockEdge, RailStyle};

use super::base_cfg;
use super::super::cairo_draw::{draw_desktop_preview, draw_lock_preview};
use super::super::image_prep::DecodedPreviewImages;

type CairoCanvas = (cairo::ImageSurface, cairo::Context);
type SizeCase = (f64, f64);

fn new_canvas(w: i32, h: i32) -> CairoCanvas {
    let surf = cairo::ImageSurface::create(cairo::Format::ARgb32, w, h).expect("image surface");
    let cr = cairo::Context::new(&surf).expect("cairo context");
    (surf, cr)
}

#[test]
fn preview_cairo_renders_cleanly_across_all_19_presets_modes_styles_and_edges() {
    let (mut desk_surf, desk_cr) = new_canvas(320, 164);
    let (mut lock_surf, lock_cr) = new_canvas(180, 164);

    for preset in all_presets() {
        for mode in ColorMode::ALL {
            let resolved = preset.resolve(mode, EyeCareMode::Comfort, false);
            for edge in DockEdge::ALL {
                for style in RailStyle::ALL {
                    let mut cfg = base_cfg();
                    cfg.preset_id = preset.id.to_string();
                    cfg.mode = mode;
                    cfg.rail_edge = edge;
                    cfg.rail_style = style;
                    cfg.output_scale = 1.25;
                    cfg.resolved = resolved.clone();
                    draw_desktop_preview(&desk_cr, 320.0, 164.0, &cfg, None);
                    draw_lock_preview(&lock_cr, 180.0, 164.0, &cfg, None);
                }
            }
        }
    }
    assert_eq!(desk_cr.status(), Ok(()));
    assert_eq!(lock_cr.status(), Ok(()));
    drop((desk_cr, lock_cr));
    desk_surf.flush();
    lock_surf.flush();

    let desk_data = desk_surf.data().expect("desk pixel data");
    assert!(desk_data.iter().any(|&b| b != 0), "desktop preview painted nothing");
    let lock_data = lock_surf.data().expect("lock pixel data");
    assert!(lock_data.iter().any(|&b| b != 0), "lock preview painted nothing");
}

#[test]
fn preview_cairo_handles_opacity_frost_ring_and_decoded_backdrops() {
    let solid_red_bgra = ((255_u32 << 24) | (200_u32 << 16) | (20_u32 << 8) | 30_u32)
        .to_ne_bytes()
        .repeat(4);
    let valid_imgs = DecodedPreviewImages {
        desktop_w: 2,
        desktop_h: 2,
        desktop_bgra: solid_red_bgra.clone(),
        lock_w: 2,
        lock_h: 2,
        lock_bgra: solid_red_bgra,
    };

    let (_, cr_img) = new_canvas(240, 140);
    let (_, cr_fb) = new_canvas(240, 140);
    for opacity in [
        None,
        Some(0.0_f32),
        Some(0.5),
        Some(1.0),
        Some(f32::NAN),
        Some(f32::INFINITY),
        Some(f32::NEG_INFINITY),
    ] {
        for frost in [None, Some(true), Some(false)] {
            let mut cfg = base_cfg();
            cfg.opacity_override = opacity;
            cfg.optical_frost_ring = frost;
            draw_desktop_preview(&cr_img, 240.0, 140.0, &cfg, Some(&valid_imgs));
            draw_lock_preview(&cr_img, 140.0, 140.0, &cfg, Some(&valid_imgs));
        }
    }
    assert_eq!(cr_img.status(), Ok(()));

    // Degenerate zero / negative image dimensions fall back cleanly to theme gradient.
    let bad_imgs = DecodedPreviewImages {
        desktop_w: 0,
        desktop_h: -4,
        desktop_bgra: vec![],
        lock_w: -2,
        lock_h: 0,
        lock_bgra: vec![],
    };
    let cfg = base_cfg();
    draw_desktop_preview(&cr_fb, 240.0, 140.0, &cfg, Some(&bad_imgs));
    draw_lock_preview(&cr_fb, 140.0, 140.0, &cfg, Some(&bad_imgs));
    assert_eq!(cr_fb.status(), Ok(()));
}

#[test]
fn preview_cairo_survives_narrow_short_and_non_finite_dimensions() {
    let sizes: [SizeCase; 18] = [
        (76.0, 82.0),
        (90.0, 72.0),
        (100.0, 84.0),
        (110.0, 70.0),
        (2.001, 2.001),
        (20.0, 20.0),
        (30.0, 30.0),
        (50.0, 50.0),
        (80.0, 50.0),
        (120.0, 80.0),
        (f64::NAN, 100.0),
        (100.0, f64::NAN),
        (f64::NAN, f64::NAN),
        (f64::INFINITY, 100.0),
        (100.0, f64::NEG_INFINITY),
        (0.0, 0.0),
        (-20.0, 40.0),
        (f64::MIN_POSITIVE, f64::MIN_POSITIVE),
    ];
    let (_, cr) = new_canvas(160, 120);
    for edge in DockEdge::ALL {
        for style in RailStyle::ALL {
            let mut cfg = base_cfg();
            cfg.rail_edge = edge;
            cfg.rail_style = style;
            for (w, h) in sizes {
                draw_desktop_preview(&cr, w, h, &cfg, None);
                draw_lock_preview(&cr, w, h, &cfg, None);
            }
        }
    }
    assert_eq!(cr.status(), Ok(()));

    // Early-return invariant: non-finite or `<= 2.0` dimensions leave canvas untouched.
    let (mut untouched, u_cr) = new_canvas(32, 32);
    let cfg = base_cfg();
    for (w, h) in [
        (0.0, 0.0),
        (2.0, 2.0),
        (1.0, 32.0),
        (-10.0, 20.0),
        (f64::NAN, 32.0),
        (32.0, f64::INFINITY),
        (-0.0, -0.0),
        (1e-12, 1e-12),
    ] {
        draw_desktop_preview(&u_cr, w, h, &cfg, None);
        draw_lock_preview(&u_cr, w, h, &cfg, None);
    }
    drop(u_cr);
    untouched.flush();
    let bytes = untouched.data().expect("untouched pixels");
    assert!(
        bytes.iter().all(|&b| b == 0),
        "early-return dimensions must not paint pixels"
    );
}

#[test]
fn preview_cairo_unified_spine_respects_explicit_edge_at_normal_and_compact_sizes() {
    // Regression guard: UnifiedSpine must branch explicitly on `cfg.rail_edge` instead of
    // guessing from `y < 20.0` / `x < 20.0`, which previously flipped Bottom spines to the top
    // edge when `h < 38.0` and Right spines to the left edge when `w < 38.0`.
    let mut cfg = base_cfg();
    cfg.rail_style = RailStyle::UnifiedSpine;
    let accent = cfg.resolved.roles.accent;
    let is_near_accent = |px: &[u8]| -> bool {
        let argb = u32::from_ne_bytes([px[0], px[1], px[2], px[3]]);
        let r = ((argb >> 16) & 0xff) as i16;
        let g = ((argb >> 8) & 0xff) as i16;
        let b = (argb & 0xff) as i16;
        (r - i16::from(accent.r)).abs() <= 16
            && (g - i16::from(accent.g)).abs() <= 16
            && (b - i16::from(accent.b)).abs() <= 16
    };

    let row_has_accent = |surf: &mut cairo::ImageSurface, w: usize, y: usize| -> bool {
        let data = surf.data().expect("surface bytes");
        (0..w).any(|x| is_near_accent(&data[(y * w + x) * 4..(y * w + x) * 4 + 4]))
    };
    let col_has_accent = |surf: &mut cairo::ImageSurface, w: usize, h: usize, x: usize| -> bool {
        let data = surf.data().expect("surface bytes");
        (0..h).any(|y| is_near_accent(&data[(y * w + x) * 4..(y * w + x) * 4 + 4]))
    };

    // Normal height (60px): Bottom sits at bottom (`y = 47..60`, pill row `53`), Top at top (`y = 0..13`, pill row `6`).
    cfg.rail_edge = DockEdge::Bottom;
    let (mut norm_bot, cr) = new_canvas(120, 60);
    draw_desktop_preview(&cr, 120.0, 60.0, &cfg, None);
    drop(cr);
    norm_bot.flush();
    assert!(row_has_accent(&mut norm_bot, 120, 53));
    assert!(!row_has_accent(&mut norm_bot, 120, 6));

    // Short height (30px, where `y = h - margin - rail_thick = 12 < 20`): Bottom must stay at bottom (`y = 17..30`, pill row `23`).
    let (mut short_bot, cr) = new_canvas(120, 30);
    draw_desktop_preview(&cr, 120.0, 30.0, &cfg, None);
    drop(cr);
    short_bot.flush();
    assert!(row_has_accent(&mut short_bot, 120, 23));
    assert!(!row_has_accent(&mut short_bot, 120, 6));

    cfg.rail_edge = DockEdge::Top;
    let (mut short_top, cr) = new_canvas(120, 30);
    draw_desktop_preview(&cr, 120.0, 30.0, &cfg, None);
    drop(cr);
    short_top.flush();
    assert!(row_has_accent(&mut short_top, 120, 6));
    assert!(!row_has_accent(&mut short_top, 120, 23));

    // Narrow width (30px, where `x = w - margin - rail_thick = 12 < 20`): Right must stay at right (`x = 17..30`, pill col `23`).
    cfg.rail_edge = DockEdge::Right;
    let (mut narrow_right, cr) = new_canvas(30, 120);
    draw_desktop_preview(&cr, 30.0, 120.0, &cfg, None);
    drop(cr);
    narrow_right.flush();
    assert!(col_has_accent(&mut narrow_right, 30, 120, 23));
    assert!(!col_has_accent(&mut narrow_right, 30, 120, 6));

    cfg.rail_edge = DockEdge::Left;
    let (mut narrow_left, cr) = new_canvas(30, 120);
    draw_desktop_preview(&cr, 30.0, 120.0, &cfg, None);
    drop(cr);
    narrow_left.flush();
    assert!(col_has_accent(&mut narrow_left, 30, 120, 6));
    assert!(!col_has_accent(&mut narrow_left, 30, 120, 23));
}
