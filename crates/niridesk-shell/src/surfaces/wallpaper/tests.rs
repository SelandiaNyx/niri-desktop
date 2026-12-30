//! Unit tests for `surfaces::wallpaper` framing math, fit-mode resolution, display prefs,
//! procedural fallback colors, bounded decoding, and suspend/resume lifecycle.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use gtk4::prelude::*;
use niridesk_design::{ColorMode, EyeCareMode, default_preset};
use niridesk_sys::{
    WallpaperDisplayPrefs, WallpaperFitMode, compute_wallpaper_draw_rect,
    resolve_effective_fit_mode,
};

use super::decode::{MAX_WALLPAPER_FILE_BYTES, decode_wallpaper_texture_bounded};
use super::paintable::{
    build_procedural_backdrop_texture, compute_ambient_blur_rect, resolve_crossfade_duration_ms,
    sanitize_wallpaper_rect, theme_fallback_rgb,
};
use super::surface::WallpaperSurface;
use crate::state::ShellModel;

type DurationCase = (&'static str, f64, bool, bool, u32);
type FitAliasCase = (&'static str, WallpaperFitMode);
type MonitorCase = (&'static str, f64, f64, f64, f64);
type ColorCase = (&'static str, &'static str, (u8, u8, u8));

/// Encode a valid 1x1 RGBA PNG in pure Rust so positive decode tests need zero fixture assets.
fn encode_1x1_rgba_png(r: u8, g: u8, b: u8, a: u8) -> Vec<u8> {
    fn crc32(data: &[u8]) -> u32 {
        let mut crc = 0xFFFF_FFFF_u32;
        for &byte in data {
            crc ^= u32::from(byte);
            for _ in 0..8 {
                let mask = (crc & 1).wrapping_neg();
                crc = (crc >> 1) ^ (0xEDB8_8320 & mask);
            }
        }
        !crc
    }
    fn adler32(data: &[u8]) -> u32 {
        let (mut s1, mut s2) = (1_u32, 0_u32);
        for &byte in data {
            s1 = (s1 + u32::from(byte)) % 65_521;
            s2 = (s2 + s1) % 65_521;
        }
        (s2 << 16) | s1
    }
    fn push_chunk(out: &mut Vec<u8>, kind: &[u8; 4], body: &[u8]) {
        out.extend_from_slice(&(body.len() as u32).to_be_bytes());
        let start = out.len();
        out.extend_from_slice(kind);
        out.extend_from_slice(body);
        let crc = crc32(&out[start..]);
        out.extend_from_slice(&crc.to_be_bytes());
    }

    let mut out = vec![0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A];
    let ihdr = [0, 0, 0, 1, 0, 0, 0, 1, 8, 6, 0, 0, 0];
    push_chunk(&mut out, b"IHDR", &ihdr);

    let scanline = [0, r, g, b, a];
    let mut zlib = vec![0x78, 0x01, 0x01, 0x05, 0x00, 0xFA, 0xFF];
    zlib.extend_from_slice(&scanline);
    zlib.extend_from_slice(&adler32(&scanline).to_be_bytes());
    push_chunk(&mut out, b"IDAT", &zlib);
    push_chunk(&mut out, b"IEND", &[]);
    out
}

/// RAII temporary directory guard that always cleans up even if an assertion panics.
struct TempDirGuard(PathBuf);

impl TempDirGuard {
    fn new(tag: &str) -> Self {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let path = std::env::temp_dir().join(format!(
            "niridesk-wp-{tag}-{}-{nanos}",
            std::process::id()
        ));
        fs::create_dir_all(&path).expect("create temp test dir");
        Self(path)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn approx_eq(a: f64, b: f64, eps: f64) -> bool {
    (a - b).abs() <= eps
}

#[test]
fn compile_time_wallpaper_constants_and_fit_mode_invariants() {
    const {
        assert!(MAX_WALLPAPER_FILE_BYTES == 64 * 1024 * 1024);
        assert!(WallpaperFitMode::ALL.len() == 5);
        assert!(WallpaperFitMode::Auto.as_str().len() == 4);
        assert!(WallpaperFitMode::Cover.as_lwe_scaling().len() == 4);
        assert!(WallpaperFitMode::Contain.as_lwe_scaling().len() == 3);
        assert!(WallpaperFitMode::Stretch.as_lwe_scaling().len() == 7);
        assert!(WallpaperFitMode::Center.as_lwe_scaling().len() == 3);
    }
}

#[test]
fn crossfade_duration_honors_prefs_reduced_motion_and_clamping() {
    let cases: [DurationCase; 17] = [
        ("fade", 0.6, true, false, 600),
        ("fade", 0.6, false, false, 0),
        ("fade", 0.6, true, true, 0),
        ("fade", 0.6, false, true, 0),
        ("none", 0.6, true, false, 0),
        ("  NONE  ", 0.9, true, false, 0),
        ("\tNoNe\n", 1.2, true, false, 0),
        ("crossfade", 0.12, true, false, 120),
        ("crossfade", 0.1244, true, false, 124),
        ("crossfade", 0.1246, true, false, 125),
        ("fade", 0.02, true, false, 120),
        ("fade", 0.0, true, false, 0),
        ("fade", -0.0, true, false, 0),
        ("fade", -0.001, true, false, 600),
        ("fade", -5.0, true, false, 600),
        ("fade", 1.5, true, false, 1500),
        ("fade", 4.5, true, false, 1500),
    ];

    for (transition, duration, animate, reduced_motion, expected) in cases {
        let prefs = WallpaperDisplayPrefs {
            transition: transition.to_string(),
            duration,
            ..Default::default()
        };
        assert_eq!(
            resolve_crossfade_duration_ms(&prefs, animate, reduced_motion),
            expected,
            "transition={transition:?} duration={duration} animate={animate} reduced={reduced_motion}"
        );
    }

    for non_finite in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        let prefs = WallpaperDisplayPrefs {
            duration: non_finite,
            ..Default::default()
        };
        assert_eq!(resolve_crossfade_duration_ms(&prefs, true, false), 600);
    }

    let huge = WallpaperDisplayPrefs {
        duration: f64::MAX,
        ..Default::default()
    };
    assert_eq!(resolve_crossfade_duration_ms(&huge, true, false), 1500);

    // Parity verification against `WallpaperDisplayPrefs::clamped_duration` (0.0..=5.0, neg/non-finite -> 0.6).
    for (raw, expected_s, expected_ms) in [
        (-5.0, 0.6, 600_u32),
        (-0.001, 0.6, 600),
        (-0.0, 0.0, 0),
        (0.0, 0.0, 0),
        (0.02, 0.02, 120),
        (0.6, 0.6, 600),
        (1.25, 1.25, 1250),
        (9.0, 5.0, 1500),
        (f64::NAN, 0.6, 600),
        (f64::INFINITY, 0.6, 600),
        (f64::NEG_INFINITY, 0.6, 600),
    ] {
        let prefs = WallpaperDisplayPrefs {
            duration: raw,
            ..Default::default()
        };
        assert!(approx_eq(prefs.clamped_duration(), expected_s, 1e-9), "raw={raw}");
        assert_eq!(
            resolve_crossfade_duration_ms(&prefs, true, false),
            expected_ms,
            "raw={raw}"
        );
    }
}

#[test]
fn wallpaper_rect_sanitization_handles_non_finite_overflow_and_tiny_dims() {
    for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        assert_eq!(sanitize_wallpaper_rect(bad, 0.0, 100.0, 100.0), None);
        assert_eq!(sanitize_wallpaper_rect(0.0, bad, 100.0, 100.0), None);
        assert_eq!(sanitize_wallpaper_rect(0.0, 0.0, bad, 100.0), None);
        assert_eq!(sanitize_wallpaper_rect(0.0, 0.0, 100.0, bad), None);
    }

    assert_eq!(sanitize_wallpaper_rect(0.0, 0.0, 0.0, 100.0), None);
    assert_eq!(sanitize_wallpaper_rect(0.0, 0.0, -0.0, 100.0), None);
    assert_eq!(sanitize_wallpaper_rect(0.0, 0.0, -5.0, 100.0), None);
    assert_eq!(sanitize_wallpaper_rect(0.0, 0.0, 100.0, -0.01), None);
    assert_eq!(sanitize_wallpaper_rect(f64::MAX, 0.0, 100.0, 100.0), None);
    assert_eq!(sanitize_wallpaper_rect(-f64::MAX, 0.0, 100.0, 100.0), None);
    assert_eq!(sanitize_wallpaper_rect(0.0, f64::from(f32::MAX) * 2.0, 100.0, 100.0), None);
    assert_eq!(sanitize_wallpaper_rect(0.0, 0.0, f64::MAX, 100.0), None);

    // Valid negative origin (e.g. centered cover overflow) and `-0.0` origin.
    assert_eq!(
        sanitize_wallpaper_rect(-240.0, -0.0, 2400.0, 1080.0),
        Some((-240.0, 0.0, 2400.0, 1080.0))
    );
    // Tiny positive dimensions clamp up to 1.0px minimum draw extent.
    assert_eq!(
        sanitize_wallpaper_rect(10.0, 20.0, 1e-12, f64::MIN_POSITIVE),
        Some((10.0, 20.0, 1.0, 1.0))
    );
    // Exact `f32::MAX` stays finite on cast.
    let f32_max = f64::from(f32::MAX);
    let max_ok = sanitize_wallpaper_rect(0.0, 0.0, f32_max, 1.0).expect("f32::MAX fits");
    assert!(max_ok.2.is_finite());
}

#[test]
fn ambient_blur_rect_covers_monitors_and_clamps_scale_extremes() {
    for bad in [0.0, -0.0, -10.0, f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        assert!(compute_ambient_blur_rect(bad, 1080.0, 1920.0, 1080.0).is_none());
        assert!(compute_ambient_blur_rect(1920.0, bad, 1920.0, 1080.0).is_none());
        assert!(compute_ambient_blur_rect(1920.0, 1080.0, bad, 1080.0).is_none());
        assert!(compute_ambient_blur_rect(1920.0, 1080.0, 1920.0, bad).is_none());
    }

    // Matching 16:9 gets exact 1.12x centered overscan.
    let (bx, by, bw, bh) =
        compute_ambient_blur_rect(1920.0, 1080.0, 1920.0, 1080.0).expect("16:9 blur rect");
    assert!(approx_eq(f64::from(bw), 1920.0 * 1.12, 0.05));
    assert!(approx_eq(f64::from(bh), 1080.0 * 1.12, 0.05));
    assert!(bx < 0.0 && by < 0.0);
    assert!(approx_eq(f64::from(bx) + f64::from(bw) * 0.5, 960.0, 0.05));
    assert!(approx_eq(f64::from(by) + f64::from(bh) * 0.5, 540.0, 0.05));

    // Extreme upper scale clamp (`bg_scale = 256.0`).
    let (_, _, bw_hi, bh_hi) =
        compute_ambient_blur_rect(4000.0, 4000.0, 10.0, 10.0).expect("clamped high scale");
    assert!(approx_eq(f64::from(bw_hi), 2560.0, 0.01));
    assert!(approx_eq(f64::from(bh_hi), 2560.0, 0.01));

    // Extreme lower scale clamp (`bg_scale = 0.01`).
    let (_, _, bw_lo, bh_lo) =
        compute_ambient_blur_rect(10.0, 10.0, 10_000.0, 10_000.0).expect("clamped low scale");
    assert!(approx_eq(f64::from(bw_lo), 100.0, 0.01));
    assert!(approx_eq(f64::from(bh_lo), 100.0, 0.01));

    // Overflow on `mw * bg_scale` cast to `f32` returns `None`.
    assert!(compute_ambient_blur_rect(100.0, 100.0, f64::MAX, 100.0).is_none());
}

#[test]
fn fit_mode_aliases_round_trip_and_auto_threshold_boundaries() {
    let aliases: [FitAliasCase; 20] = [
        ("auto", WallpaperFitMode::Auto),
        (" SMART ", WallpaperFitMode::Auto),
        ("adaptive", WallpaperFitMode::Auto),
        ("", WallpaperFitMode::Auto),
        ("unknown-mode", WallpaperFitMode::Auto),
        ("cover", WallpaperFitMode::Cover),
        ("fill", WallpaperFitMode::Cover),
        ("CROP", WallpaperFitMode::Cover),
        ("contain", WallpaperFitMode::Contain),
        ("fit", WallpaperFitMode::Contain),
        ("letterbox", WallpaperFitMode::Contain),
        ("inside", WallpaperFitMode::Contain),
        ("stretch", WallpaperFitMode::Stretch),
        ("fill-stretch", WallpaperFitMode::Stretch),
        ("fill_stretch", WallpaperFitMode::Stretch),
        ("distort", WallpaperFitMode::Stretch),
        ("center", WallpaperFitMode::Center),
        ("original", WallpaperFitMode::Center),
        ("original_center", WallpaperFitMode::Center),
        ("unscaled", WallpaperFitMode::Center),
    ];
    for (raw, expected) in aliases {
        assert_eq!(WallpaperFitMode::parse(raw), expected, "alias={raw:?}");
    }
    assert_eq!(WallpaperFitMode::parse("none"), WallpaperFitMode::Center);
    for mode in WallpaperFitMode::ALL {
        assert_eq!(WallpaperFitMode::parse(mode.as_str()), mode);
    }

    // Exact 1.25 aspect mismatch threshold for `Auto`.
    assert_eq!(
        resolve_effective_fit_mode(WallpaperFitMode::Auto, Some((1250, 1000)), Some((1000, 1000))),
        WallpaperFitMode::Cover
    );
    assert_eq!(
        resolve_effective_fit_mode(WallpaperFitMode::Auto, Some((1251, 1000)), Some((1000, 1000))),
        WallpaperFitMode::Contain
    );
    assert_eq!(
        resolve_effective_fit_mode(WallpaperFitMode::Auto, Some((1000, 1250)), Some((1000, 1000))),
        WallpaperFitMode::Cover
    );
    assert_eq!(
        resolve_effective_fit_mode(WallpaperFitMode::Auto, Some((1000, 1251)), Some((1000, 1000))),
        WallpaperFitMode::Contain
    );
    assert_eq!(
        resolve_effective_fit_mode(WallpaperFitMode::Auto, None, Some((1920, 1080))),
        WallpaperFitMode::Contain
    );
    assert_eq!(
        resolve_effective_fit_mode(WallpaperFitMode::Auto, Some((1920, 0)), Some((1920, 1080))),
        WallpaperFitMode::Contain
    );
    assert_eq!(
        resolve_effective_fit_mode(WallpaperFitMode::Stretch, Some((1, 9)), Some((1920, 1080))),
        WallpaperFitMode::Stretch
    );
}

#[test]
fn draw_rect_solver_handles_monitor_topologies_zoom_and_alignment() {
    let monitors: [MonitorCase; 8] = [
        ("1080p-with-4k", 1920.0, 1080.0, 3840.0, 2160.0),
        ("16x10-with-16x9", 1920.0, 1200.0, 1920.0, 1080.0),
        ("21x9-with-16x9", 3440.0, 1440.0, 1920.0, 1080.0),
        ("32x9-with-portrait", 5120.0, 1440.0, 1080.0, 1920.0),
        ("portrait-with-32x9", 2160.0, 3840.0, 3840.0, 1080.0),
        ("laptop-3x2-with-square", 2256.0, 1504.0, 1000.0, 1000.0),
        ("8k-with-4x3", 7680.0, 4320.0, 1600.0, 1200.0),
        ("1x1-tiny", 1.0, 1.0, 1.0, 1.0),
    ];
    let default_prefs = WallpaperDisplayPrefs::default();
    for (label, vw, vh, mw, mh) in monitors {
        let (dx, dy, dw, dh, _) = compute_wallpaper_draw_rect(vw, vh, mw, mh, &default_prefs);
        let draw = sanitize_wallpaper_rect(dx, dy, dw, dh).expect(label);
        assert!(draw.2.is_finite() && draw.2 >= 1.0, "{label}");
        assert!(draw.3.is_finite() && draw.3 >= 1.0, "{label}");
        let blur = compute_ambient_blur_rect(vw, vh, mw, mh).expect(label);
        assert!(f64::from(blur.2) + 0.1 >= vw && f64::from(blur.3) + 0.1 >= vh, "{label}");
    }

    // `Center` keeps smaller media 1:1 and scales down larger media proportionally.
    let center_prefs = WallpaperDisplayPrefs {
        mode: "center".to_string(),
        ..Default::default()
    };
    let (cx, cy, cw, ch, mode) =
        compute_wallpaper_draw_rect(1920.0, 1080.0, 640.0, 480.0, &center_prefs);
    assert_eq!(mode, WallpaperFitMode::Center);
    assert!(approx_eq(cw, 640.0, 1e-6) && approx_eq(ch, 480.0, 1e-6));
    assert!(approx_eq(cx, 640.0, 1e-6) && approx_eq(cy, 300.0, 1e-6));

    let (_, _, cw_big, ch_big, _) =
        compute_wallpaper_draw_rect(1000.0, 500.0, 4000.0, 1000.0, &center_prefs);
    assert!(approx_eq(cw_big, 1000.0, 1e-6) && approx_eq(ch_big, 250.0, 1e-6));

    // Alignment and zoom clamping including non-finite & negative zoom inputs.
    let clamped_prefs = WallpaperDisplayPrefs {
        mode: "contain".to_string(),
        align_x: -5.0,
        align_y: 9.0,
        zoom: 9.0,
        ..Default::default()
    };
    let (ax, ay, zw, zh, _) =
        compute_wallpaper_draw_rect(1000.0, 1000.0, 500.0, 500.0, &clamped_prefs);
    assert!(approx_eq(zw, 2500.0, 1e-6) && approx_eq(zh, 2500.0, 1e-6));
    assert!(approx_eq(ax, 0.0, 1e-6) && approx_eq(ay, -1500.0, 1e-6));

    let fallback_prefs = WallpaperDisplayPrefs {
        mode: "stretch".to_string(),
        align_x: f64::NAN,
        align_y: f64::INFINITY,
        zoom: -2.0,
        ..Default::default()
    };
    let (fx, fy, fw, fh, fm) =
        compute_wallpaper_draw_rect(800.0, 600.0, f64::NAN, f64::MAX, &fallback_prefs);
    assert_eq!(fm, WallpaperFitMode::Stretch);
    assert!(approx_eq(fx, 0.0, 1e-6) && approx_eq(fy, 0.0, 1e-6));
    assert!(approx_eq(fw, 800.0, 1e-6) && approx_eq(fh, 600.0, 1e-6));
}

#[test]
fn display_prefs_bg_hex_sanitization_and_theme_fallback_rgb() {
    let cases: [ColorCase; 8] = [
        ("#39C5BB", "#39c5bb", (0x39, 0xC5, 0xBB)),
        ("  ff00aa \t\n", "#ff00aa", (0xFF, 0x00, 0xAA)),
        ("#80123456", "#123456", (0x12, 0x34, 0x56)),
        ("AABBCCDD", "#bbccdd", (0xBB, 0xCC, 0xDD)),
        ("#123", "#0b0f14", (0x0B, 0x0F, 0x14)),
        ("#zzzzzz", "#0b0f14", (0x0B, 0x0F, 0x14)),
        ("#\u{202E}ffffff", "#0b0f14", (0x0B, 0x0F, 0x14)),
        ("", "#0b0f14", (0x0B, 0x0F, 0x14)),
    ];
    for (raw, expected_hex, (r, g, b)) in cases {
        let prefs = WallpaperDisplayPrefs {
            bg_color: raw.to_string(),
            ..Default::default()
        };
        assert_eq!(prefs.sanitized_bg_hex(), expected_hex, "raw={raw:?}");
        let (rf, gf, bf) = prefs.bg_rgb_f32();
        assert!((rf - f32::from(r) / 255.0).abs() < 1e-5);
        assert!((gf - f32::from(g) / 255.0).abs() < 1e-5);
        assert!((bf - f32::from(b) / 255.0).abs() < 1e-5);
    }

    for mode in [ColorMode::Dark, ColorMode::Light] {
        let theme = default_preset().resolve(mode, EyeCareMode::Standard, false);
        let (r, g, b) = theme_fallback_rgb(&theme);
        assert!((0.0..=1.0).contains(&r) && (0.0..=1.0).contains(&g) && (0.0..=1.0).contains(&b));
        assert!((r - f32::from(theme.roles.surface_sunken.r) / 255.0).abs() < 1e-6);

        let tex = build_procedural_backdrop_texture(&theme);
        assert_eq!(tex.width(), 160);
        assert_eq!(tex.height(), 90);
        assert_eq!(tex.format(), gdk4::MemoryFormat::R8g8b8a8);
    }
}

#[test]
fn bounded_wallpaper_decoder_rejects_bad_inputs_and_handles_hostile_names() {
    let dir = TempDirGuard::new("dec");
    let root = dir.path();

    assert!(decode_wallpaper_texture_bounded(root).is_none());
    assert!(decode_wallpaper_texture_bounded(&root.join("missing.png")).is_none());

    let empty = root.join("empty.png");
    fs::write(&empty, b"").expect("write empty file");
    assert!(decode_wallpaper_texture_bounded(&empty).is_none());

    let corrupt = root.join("corrupt.png");
    fs::write(&corrupt, b"\x89PNG\r\n\x1a\ntruncated").expect("write corrupt png");
    assert!(decode_wallpaper_texture_bounded(&corrupt).is_none());

    let hostile = root.join("wp 'quote' & $100% 中文.png");
    fs::write(&hostile, b"not-an-image").expect("write hostile name");
    assert!(decode_wallpaper_texture_bounded(&hostile).is_none());

    #[cfg(unix)]
    {
        let dangling = root.join("dangling.png");
        std::os::unix::fs::symlink(root.join("no-such-file.png"), &dangling)
            .expect("create dangling symlink");
        assert!(decode_wallpaper_texture_bounded(&dangling).is_none());

        let link_corrupt = root.join("link-corrupt.png");
        std::os::unix::fs::symlink(&corrupt, &link_corrupt).expect("create corrupt symlink");
        assert!(decode_wallpaper_texture_bounded(&link_corrupt).is_none());
    }

    let valid_png = encode_1x1_rgba_png(57, 197, 187, 255);
    let valid_path = root.join("ok 'quote' & $100% 中文.png");
    fs::write(&valid_path, &valid_png).expect("write valid png");
    let decoded = decode_wallpaper_texture_bounded(&valid_path).expect("decode valid 1x1 png");
    assert_eq!(decoded.width(), 1);
    assert_eq!(decoded.height(), 1);

    #[cfg(unix)]
    {
        let link_valid = root.join("link-valid.png");
        std::os::unix::fs::symlink(&valid_path, &link_valid).expect("create valid symlink");
        let linked = decode_wallpaper_texture_bounded(&link_valid).expect("follow valid symlink");
        assert_eq!((linked.width(), linked.height()), (1, 1));
    }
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
            .push(("synthetic-wp.png".to_string(), tex));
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
