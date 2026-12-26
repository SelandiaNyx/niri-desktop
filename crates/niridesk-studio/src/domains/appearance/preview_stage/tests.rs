//! Unit tests for the Domain 1 miniature Desktop + Lock Screen preview stage.

use niridesk_design::{ColorMode, EyeCareMode, all_presets, tr, validate_single_language_copy};
use niridesk_ipc::{DockEdge, UiLocale};
use niridesk_sys::{WallpaperLibrarySnapshot, WallpaperStateFile};

use crate::runtime::ActiveThemeConfig;

use super::cairo_draw::{draw_desktop_preview, draw_lock_preview};
use super::image_prep::{format_lock_preview_clock, resolve_preview_wallpaper_path};

#[test]
fn preview_stage_clock_and_copy_strictly_obey_single_language_rules() {
    for loc in UiLocale::ALL {
        let (hhmm, date_line) = format_lock_preview_clock(true, "UTC", loc);
        assert!(hhmm.contains(':'));
        validate_single_language_copy(loc, &date_line)
            .unwrap_or_else(|e| panic!("lock date {date_line:?} ({loc}) -> {e}"));
        for (zh, en) in [
            ("桌面与锁屏实时预览", "Desktop & Lock Screen Preview"),
            ("桌面", "Desktop"),
            ("锁屏", "Lock Screen"),
            ("壁纸库", "Wallpapers"),
            ("侧栏与停靠", "Rail & Layout"),
            ("登录与锁屏", "Greeter & Lock"),
        ] {
            let txt = tr(loc, zh, en);
            validate_single_language_copy(loc, txt)
                .unwrap_or_else(|e| panic!("preview copy {txt:?} ({loc}) -> {e}"));
        }
    }
}

#[test]
fn preview_cairo_renders_cleanly_across_all_19_presets_modes_and_edges() {
    let surf = cairo::ImageSurface::create(cairo::Format::ARgb32, 320, 164).unwrap();
    let cr = cairo::Context::new(&surf).unwrap();

    for preset in all_presets() {
        for mode in ColorMode::ALL {
            for edge in [
                DockEdge::Top,
                DockEdge::Bottom,
                DockEdge::Left,
                DockEdge::Right,
            ] {
                let resolved = preset.resolve(mode, EyeCareMode::Comfort, false);
                let mut cfg = ActiveThemeConfig::from_files(
                    &Default::default(),
                    &Default::default(),
                    &Default::default(),
                    1.25,
                );
                cfg.preset_id = preset.id.to_string();
                cfg.mode = mode;
                cfg.rail_edge = edge;
                cfg.resolved = resolved;
                draw_desktop_preview(&cr, 320.0, 164.0, &cfg, None);
                draw_lock_preview(&cr, 180.0, 164.0, &cfg, None);
            }
        }
    }
}

#[test]
fn wallpaper_preview_resolver_returns_none_gracefully_for_empty_state() {
    let state = WallpaperStateFile::default();
    let lib = WallpaperLibrarySnapshot::default();
    assert!(resolve_preview_wallpaper_path(&state, &lib, None).is_none());
}

#[test]
fn preview_cairo_survives_narrow_short_and_non_finite_dimensions() {
    let surf = cairo::ImageSurface::create(cairo::Format::ARgb32, 160, 120).unwrap();
    let cr = cairo::Context::new(&surf).unwrap();
    let cfg = ActiveThemeConfig::from_files(
        &Default::default(),
        &Default::default(),
        &Default::default(),
        1.0,
    );

    // Covers `48 < work_w < 80` and `42 < work_h < 52` for both horizontal and vertical rails.
    let sizes = [
        (76.0, 82.0),
        (90.0, 72.0),
        (100.0, 84.0),
        (110.0, 70.0),
        (f64::NAN, 100.0),
        (100.0, f64::NAN),
        (f64::INFINITY, 100.0),
        (100.0, f64::NEG_INFINITY),
        (0.0, 0.0),
        (-20.0, 40.0),
    ];
    for edge in [
        DockEdge::Top,
        DockEdge::Bottom,
        DockEdge::Left,
        DockEdge::Right,
    ] {
        let mut c = cfg.clone();
        c.rail_edge = edge;
        for (w, h) in sizes {
            draw_desktop_preview(&cr, w, h, &c, None);
            draw_lock_preview(&cr, w, h, &c, None);
        }
    }
}
