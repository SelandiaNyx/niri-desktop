//! Unit tests for `surfaces::wallpaper` framing math, bounded decoding, and suspend/resume.

use std::fs;
use std::time::{SystemTime, UNIX_EPOCH};

use gtk4::prelude::*;
use niridesk_sys::{WallpaperDisplayPrefs, compute_wallpaper_draw_rect};

use super::paintable::{
    compute_ambient_blur_rect, resolve_crossfade_duration_ms, sanitize_wallpaper_rect,
};
use super::surface::{WallpaperSurface, decode_wallpaper_texture_bounded};
use crate::state::ShellModel;

#[test]
fn crossfade_duration_honors_prefs_reduced_motion_and_clamping() {
    let mut prefs = WallpaperDisplayPrefs {
        duration: 0.6,
        ..Default::default()
    };
    assert_eq!(resolve_crossfade_duration_ms(&prefs, true, false), 600);
    assert_eq!(resolve_crossfade_duration_ms(&prefs, false, false), 0);
    assert_eq!(resolve_crossfade_duration_ms(&prefs, true, true), 0);

    prefs.duration = 0.02;
    assert_eq!(resolve_crossfade_duration_ms(&prefs, true, false), 120);

    prefs.duration = 4.5;
    assert_eq!(resolve_crossfade_duration_ms(&prefs, true, false), 1500);

    prefs.duration = f64::NAN;
    assert_eq!(resolve_crossfade_duration_ms(&prefs, true, false), 600);

    prefs.transition = "none".to_string();
    assert_eq!(resolve_crossfade_duration_ms(&prefs, true, false), 0);
}

#[test]
fn wallpaper_rect_sanitization_handles_extreme_ratios_and_degenerate_inputs() {
    assert_eq!(sanitize_wallpaper_rect(f64::NAN, 0.0, 100.0, 100.0), None);
    assert_eq!(sanitize_wallpaper_rect(0.0, 0.0, 0.0, 100.0), None);
    assert_eq!(sanitize_wallpaper_rect(0.0, 0.0, -5.0, 100.0), None);
    assert_eq!(sanitize_wallpaper_rect(f64::MAX, 0.0, 100.0, 100.0), None);
    assert_eq!(sanitize_wallpaper_rect(0.0, 0.0, f64::MAX, 100.0), None);

    // Extreme 32:9 ultrawide (5120x1440) with 9:16 portrait media (1080x1920)
    let prefs = WallpaperDisplayPrefs::default();
    let (dx, dy, dw, dh, _) = compute_wallpaper_draw_rect(5120.0, 1440.0, 1080.0, 1920.0, &prefs);
    let draw = sanitize_wallpaper_rect(dx, dy, dw, dh).expect("valid 32:9 rect");
    assert!(draw.2.is_finite() && draw.2 >= 1.0);
    assert!(draw.3.is_finite() && draw.3 >= 1.0);
    let blur = compute_ambient_blur_rect(5120.0, 1440.0, 1080.0, 1920.0).expect("valid blur rect");
    assert!(blur.2 >= 5120.0 && blur.3 >= 1440.0);

    // Extreme 9:16 portrait display (2160x3840) with 32:9 panorama (3840x1080)
    let (dx2, dy2, dw2, dh2, _) =
        compute_wallpaper_draw_rect(2160.0, 3840.0, 3840.0, 1080.0, &prefs);
    let draw2 = sanitize_wallpaper_rect(dx2, dy2, dw2, dh2).expect("valid 9:16 rect");
    assert!(draw2.2.is_finite() && draw2.3.is_finite());
    assert!(compute_ambient_blur_rect(2160.0, 3840.0, 0.0, 1080.0).is_none());
}

#[test]
fn ambient_blur_rect_rejects_degenerate_viewports_and_non_finite_dims() {
    assert!(compute_ambient_blur_rect(0.0, 1080.0, 1920.0, 1080.0).is_none());
    assert!(compute_ambient_blur_rect(-10.0, 1080.0, 1920.0, 1080.0).is_none());
    assert!(compute_ambient_blur_rect(1920.0, 0.0, 1920.0, 1080.0).is_none());
    assert!(compute_ambient_blur_rect(1920.0, f64::NAN, 1920.0, 1080.0).is_none());
    assert!(compute_ambient_blur_rect(1920.0, 1080.0, 1920.0, -1.0).is_none());
}

#[test]
fn bounded_wallpaper_decoder_rejects_directory_missing_and_corrupt_files() {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let dir = std::env::temp_dir().join(format!("niridesk-wp-dec-{}-{nanos}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();

    assert!(decode_wallpaper_texture_bounded(&dir).is_none());
    assert!(decode_wallpaper_texture_bounded(&dir.join("missing.png")).is_none());

    let corrupt = dir.join("corrupt.png");
    fs::write(&corrupt, b"\x89PNG\r\n\x1a\ntruncated").unwrap();
    assert!(decode_wallpaper_texture_bounded(&corrupt).is_none());

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn mixed_media_suspend_releases_textures_and_resume_seeds_active_slot() {
    crate::run_on_gtk_test_thread(|| {
        if !crate::init_gtk_test_display() {
            return;
        }
        let app = gtk4::Application::builder()
            .application_id("org.niridesk.Shell.WallpaperUnit")
            .flags(gio::ApplicationFlags::NON_UNIQUE)
            .build();
        app.register(None::<&gio::Cancellable>).unwrap();
        let store = niridesk_sys::StateStore::open_in_memory().unwrap();
        let model = ShellModel::new(true, store, niridesk_sys::UserDesktopState::default());
        let mut wp = WallpaperSurface::new(&app, &model);

        // Seed cache + flip stack to `slot_b` (`active_slot_is_a = false`), then suspend
        // as if `niridesk-wallpaperd` took over `Layer::Background`.
        let bytes = glib::Bytes::from_static(&[57, 197, 187, 255]);
        let tex = gdk4::MemoryTexture::new(1, 1, gdk4::MemoryFormat::R8g8b8a8, &bytes, 4)
            .upcast::<gdk4::Texture>();
        wp.texture_cache
            .borrow_mut()
            .push(("/tmp/fake-wp.png".to_string(), tex));
        wp.active_slot_is_a.set(false);
        wp.stack.set_visible_child_name("slot_b");
        assert_eq!(wp.texture_cache_len(), 1);

        wp.suspend_for_external();
        assert_eq!(wp.texture_cache_len(), 0);
        assert!(!wp.has_active_paintable());
        assert!(wp.pic_a.paintable().is_none());
        assert!(wp.pic_b.paintable().is_none());
        assert!(!wp.window.is_visible());
        assert!((wp.window.opacity() - 1.0).abs() < f64::EPSILON);

        // Switching back from external renderer with `None` or procedural fallback must
        // populate the active stack slot cleanly instead of leaving an empty black child.
        wp.apply_wallpaper(None, &model.theme, false);
        assert!(wp.has_active_paintable());
        assert!(wp.pic_b.paintable().is_some());
    });
}
