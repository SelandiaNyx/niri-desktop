//! Clock/pill single-language copy rules, wallpaper path resolution, and BMP decode/blur tests.

use std::fs::{self, File};
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use niridesk_design::{ColorMode, EyeCareMode, all_presets, tr, validate_single_language_copy};
use niridesk_ipc::UiLocale;
use niridesk_sys::{
    AspectCategory, WallpaperBackendsInstalled, WallpaperItem, WallpaperKind,
    WallpaperLibrarySnapshot, WallpaperOutputOverride, WallpaperResolution,
    WallpaperSelectionEntry, WallpaperSource, WallpaperStateFile,
};

use super::super::image_prep::{
    decode_preview_images, format_lock_preview_clock, format_stage_theme_pill,
    resolve_preview_wallpaper_path,
};
use super::{
    MAX_TEST_WALLPAPER_BYTES, PREVIEW_DESKTOP_MAX_H, PREVIEW_DESKTOP_MAX_W, PREVIEW_LOCK_MAX_H,
    PREVIEW_LOCK_MAX_W, base_cfg,
};

struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(tag: &str) -> Self {
        static SEQ: AtomicU64 = AtomicU64::new(0);
        let seq = SEQ.fetch_add(1, Ordering::Relaxed);
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let path = std::env::temp_dir().join(format!(
            "niridesk-preview-stage-{tag}-{}-{nanos}-{seq}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).expect("create unique temp dir");
        Self { path }
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

fn assert_hhmm(hhmm: &str) {
    let b = hhmm.as_bytes();
    assert_eq!(b.len(), 5, "expected HH:MM, got {hhmm:?}");
    assert_eq!(b[2], b':', "expected colon in {hhmm:?}");
    let hour: u8 = hhmm[0..2].parse().expect("valid hour digits");
    let min: u8 = hhmm[3..5].parse().expect("valid minute digits");
    assert!(hour < 24 && min < 60, "out-of-range time {hhmm:?}");
}

fn sample_item(
    id: &str,
    canonical_key: &str,
    project_dir: Option<PathBuf>,
    media_path: PathBuf,
    preview_path: Option<PathBuf>,
) -> WallpaperItem {
    WallpaperItem {
        id: id.into(),
        workshop_id: None,
        title: id.into(),
        kind: WallpaperKind::Image,
        source: WallpaperSource::Local,
        canonical_key: canonical_key.into(),
        project_dir,
        media_path,
        preview_path,
        tags: vec![],
        resolution: WallpaperResolution::Fhd1080p,
        dimensions: Some((1920, 1080)),
        aspect: AspectCategory::Standard16x9,
        content_rating: "everyone".into(),
        favorite: false,
        file_size_bytes: 16,
        modified_unix_secs: 0,
    }
}

/// Build a valid uncompressed 24-bit BMP (bottom-up BGR) in pure Rust bytes without external deps.
fn build_bmp_24bpp(width: u32, height: u32, pixel_rgb: impl Fn(u32, u32) -> [u8; 3]) -> Vec<u8> {
    let row_bytes = (width * 3).div_ceil(4) * 4;
    let pixel_size = row_bytes * height;
    let file_size = 54 + pixel_size;
    let mut out = Vec::with_capacity(file_size as usize);
    // BITMAPFILEHEADER (14 bytes)
    out.extend_from_slice(b"BM");
    out.extend_from_slice(&file_size.to_le_bytes());
    out.extend_from_slice(&0_u32.to_le_bytes());
    out.extend_from_slice(&54_u32.to_le_bytes());
    // BITMAPINFOHEADER (40 bytes)
    out.extend_from_slice(&40_u32.to_le_bytes());
    out.extend_from_slice(&width.to_le_bytes());
    out.extend_from_slice(&height.to_le_bytes());
    out.extend_from_slice(&1_u16.to_le_bytes()); // planes
    out.extend_from_slice(&24_u16.to_le_bytes()); // bpp
    out.extend_from_slice(&0_u32.to_le_bytes()); // BI_RGB
    out.extend_from_slice(&pixel_size.to_le_bytes());
    out.extend_from_slice(&2835_u32.to_le_bytes());
    out.extend_from_slice(&2835_u32.to_le_bytes());
    out.extend_from_slice(&0_u32.to_le_bytes());
    out.extend_from_slice(&0_u32.to_le_bytes());
    // Bottom-up BGR rows padded to 4 bytes
    let pad = (row_bytes - width * 3) as usize;
    for y in (0..height).rev() {
        for x in 0..width {
            let [r, g, b] = pixel_rgb(x, y);
            out.extend_from_slice(&[b, g, r]);
        }
        out.extend(std::iter::repeat_n(0_u8, pad));
    }
    out
}

#[test]
fn preview_stage_clock_pill_and_copy_strictly_obey_single_language_rules() {
    let oversize_tz = "X".repeat(512);
    let tz_cases = [
        (true, "UTC"),
        (false, "UTC"),
        (false, "Asia/Shanghai"),
        (false, "America/New_York"),
        (false, ""),
        (false, "   \t\n  "),
        (false, "Mars/Olympus_Mons"),
        (false, "UTC\u{202E}\n\x07"),
        (false, oversize_tz.as_str()),
    ];
    for loc in UiLocale::ALL {
        for (sync_sys, tz) in tz_cases {
            let (hhmm, date_line) = format_lock_preview_clock(sync_sys, tz, loc);
            assert_hhmm(&hhmm);
            validate_single_language_copy(loc, &date_line)
                .unwrap_or_else(|e| panic!("lock date {date_line:?} ({loc}, tz={tz:?}) -> {e}"));
        }
        for (zh, en) in [
            ("桌面与锁屏实时预览", "Desktop & Lock Screen Preview"),
            ("桌面", "Desktop"),
            ("锁屏", "Lock Screen"),
            ("壁纸库", "Wallpapers"),
            ("侧栏与停靠", "Rail & Layout"),
            ("登录与锁屏", "Greeter & Lock"),
            ("实时锁屏预览", "Live Lock Preview"),
        ] {
            let txt = tr(loc, zh, en);
            validate_single_language_copy(loc, txt)
                .unwrap_or_else(|e| panic!("preview copy {txt:?} ({loc}) -> {e}"));
        }

        // Theme pill purity across all 19 presets × 2 modes × 2 locales.
        for preset in all_presets() {
            for mode in ColorMode::ALL {
                let mut cfg = base_cfg();
                cfg.preset_id = preset.id.to_string();
                cfg.mode = mode;
                cfg.locale = loc;
                cfg.resolved = preset.resolve(mode, EyeCareMode::Comfort, false);
                let pill = format_stage_theme_pill(&cfg);
                assert!(pill.contains(" · "), "pill missing separator: {pill:?}");
                validate_single_language_copy(loc, &pill)
                    .unwrap_or_else(|e| panic!("pill {pill:?} ({loc}, {}) -> {e}", preset.id));
            }
        }
    }
}

#[test]
fn wallpaper_preview_resolver_prioritizes_output_global_library_and_extensions() {
    let root = TempDir::new("wp-resolve");
    let empty_state = WallpaperStateFile::default();
    let empty_lib = WallpaperLibrarySnapshot::default();
    assert!(resolve_preview_wallpaper_path(&empty_state, &empty_lib, None).is_none());

    let p_png = root.path().join("global.png");
    let p_webp = root.path().join("out.WEBP");
    let p_prev = root.path().join("thumb.jpg");
    let p_video = root.path().join("clip.mp4");
    let p_txt = root.path().join("note.txt");
    for p in [&p_png, &p_webp, &p_prev, &p_video, &p_txt] {
        fs::write(p, b"stub").expect("write stub");
    }
    let proj_dir = root.path().join("workshop-proj");
    fs::create_dir_all(&proj_dir).expect("create proj dir");

    let lib = WallpaperLibrarySnapshot {
        items: vec![sample_item(
            "ws-1",
            "canon-key-1",
            Some(proj_dir.clone()),
            p_video.clone(),
            Some(p_prev.clone()),
        )],
        assets_dir: None,
        backends: WallpaperBackendsInstalled::default(),
        scanned_roots: vec![],
        truncated: false,
    };

    // Library fallback when no selection is present.
    assert_eq!(
        resolve_preview_wallpaper_path(&empty_state, &lib, None),
        Some(p_prev.clone())
    );

    // Match library item by `canonical_key` and `project_dir`.
    let mut state = WallpaperStateFile {
        selection: Some(WallpaperSelectionEntry {
            path: "canon-key-1".into(),
            ..Default::default()
        }),
        ..Default::default()
    };
    assert_eq!(
        resolve_preview_wallpaper_path(&state, &lib, None),
        Some(p_prev.clone())
    );
    state.selection = Some(WallpaperSelectionEntry {
        path: proj_dir.to_string_lossy().into_owned(),
        ..Default::default()
    });
    assert_eq!(
        resolve_preview_wallpaper_path(&state, &lib, None),
        Some(p_prev.clone())
    );

    // Per-output override wins over global selection; empty/whitespace override falls back.
    state.selection = Some(WallpaperSelectionEntry {
        path: p_png.to_string_lossy().into_owned(),
        ..Default::default()
    });
    state.outputs.insert(
        "OUT-A".into(),
        WallpaperOutputOverride {
            selection: Some(WallpaperSelectionEntry {
                path: p_webp.to_string_lossy().into_owned(),
                ..Default::default()
            }),
            ..Default::default()
        },
    );
    assert_eq!(
        resolve_preview_wallpaper_path(&state, &empty_lib, Some("OUT-A")),
        Some(p_webp.clone())
    );
    assert_eq!(
        resolve_preview_wallpaper_path(&state, &empty_lib, Some("OUT-B")),
        Some(p_png.clone())
    );
    state.outputs.insert(
        "OUT-WS".into(),
        WallpaperOutputOverride {
            selection: Some(WallpaperSelectionEntry {
                path: "   ".into(),
                ..Default::default()
            }),
            ..Default::default()
        },
    );
    assert_eq!(
        resolve_preview_wallpaper_path(&state, &empty_lib, Some("OUT-WS")),
        Some(p_png)
    );

    // Non-image / unsupported extensions are rejected cleanly when not in library.
    for ext in ["mp4", "webm", "txt", "svg", "gif"] {
        let p = root.path().join(format!("sample.{ext}"));
        fs::write(&p, b"stub").expect("write unsupported ext");
        let st = WallpaperStateFile {
            selection: Some(WallpaperSelectionEntry {
                path: p.to_string_lossy().into_owned(),
                ..Default::default()
            }),
            ..Default::default()
        };
        assert_eq!(resolve_preview_wallpaper_path(&st, &empty_lib, None), None);
    }

    // Supported static image extensions (ASCII case-insensitive) resolve when existing.
    for ext in ["png", "jpg", "JPEG", "webp", "BMP", "avif"] {
        let p = root.path().join(format!("ok.{ext}"));
        fs::write(&p, b"stub").expect("write supported ext");
        let st = WallpaperStateFile {
            selection: Some(WallpaperSelectionEntry {
                path: p.to_string_lossy().into_owned(),
                ..Default::default()
            }),
            ..Default::default()
        };
        assert_eq!(
            resolve_preview_wallpaper_path(&st, &empty_lib, None),
            Some(p)
        );
    }

    // Relative path, parent traversal (`..`), live symlink, and dangling symlink are rejected.
    let sub_dir = root.path().join("sub");
    fs::create_dir_all(&sub_dir).expect("create sub dir");
    let parent_traversal = sub_dir.join("..").join("out.WEBP");
    let live_link = root.path().join("live-link.png");
    symlink(&p_webp, &live_link).expect("live symlink");
    let dangling = root.path().join("dangling.png");
    symlink(root.path().join("missing.png"), &dangling).expect("dangling link");

    for rejected in [
        "relative/wallpaper.png".to_string(),
        parent_traversal.to_string_lossy().into_owned(),
        live_link.to_string_lossy().into_owned(),
        dangling.to_string_lossy().into_owned(),
    ] {
        let st = WallpaperStateFile {
            selection: Some(WallpaperSelectionEntry {
                path: rejected.clone(),
                ..Default::default()
            }),
            ..Default::default()
        };
        assert_eq!(
            resolve_preview_wallpaper_path(&st, &empty_lib, None),
            None,
            "expected unsafe path {rejected:?} to be rejected"
        );
    }

    // Library fallback also skips unsafe symlink/traversal preview paths.
    let unsafe_lib = WallpaperLibrarySnapshot {
        items: vec![
            sample_item(
                "sym",
                "sym-key",
                None,
                live_link.clone(),
                Some(live_link),
            ),
            sample_item(
                "trav",
                "trav-key",
                None,
                parent_traversal.clone(),
                Some(parent_traversal),
            ),
            sample_item(
                "rel",
                "rel-key",
                None,
                PathBuf::from("rel.png"),
                Some(PathBuf::from("rel.png")),
            ),
        ],
        assets_dir: None,
        backends: WallpaperBackendsInstalled::default(),
        scanned_roots: vec![],
        truncated: false,
    };
    assert_eq!(
        resolve_preview_wallpaper_path(&empty_state, &unsafe_lib, None),
        None
    );
}

#[test]
fn decode_preview_images_rejects_bad_files_oversize_and_blurs_valid_bmp() {
    let root = TempDir::new("decode-wp");
    let dir = root.path();

    assert!(decode_preview_images(dir).is_none());
    assert!(decode_preview_images(&dir.join("missing.png")).is_none());

    let empty = dir.join("empty.png");
    fs::write(&empty, b"").expect("write empty");
    assert!(decode_preview_images(&empty).is_none());

    let corrupt = dir.join("corrupt.png");
    fs::write(&corrupt, b"\x89PNG\r\n\x1a\nbad").expect("write corrupt");
    assert!(decode_preview_images(&corrupt).is_none());

    let oversize = dir.join("oversize.png");
    File::create(&oversize)
        .expect("create oversize")
        .set_len(MAX_TEST_WALLPAPER_BYTES + 1)
        .expect("set oversize len");
    assert!(decode_preview_images(&oversize).is_none());

    // Valid two-tone 16x4 BMP (left black, right white) verifies decode bounds and box blur.
    let two_tone = dir.join("two_tone.bmp");
    fs::write(
        &two_tone,
        build_bmp_24bpp(16, 4, |x, _| if x < 8 { [0, 0, 0] } else { [255, 255, 255] }),
    )
    .expect("write two-tone bmp");

    // Relative path, parent traversal (`..`), and live symlink to a valid BMP must all be rejected.
    let sub_dir = dir.join("sub");
    fs::create_dir_all(&sub_dir).expect("create sub dir");
    let traversal_bmp = sub_dir.join("..").join("two_tone.bmp");
    let link_bmp = dir.join("link_two_tone.bmp");
    symlink(&two_tone, &link_bmp).expect("symlink to valid bmp");
    assert!(decode_preview_images(Path::new("two_tone.bmp")).is_none());
    assert!(decode_preview_images(&traversal_bmp).is_none());
    assert!(decode_preview_images(&link_bmp).is_none());

    let decoded = decode_preview_images(&two_tone).expect("valid two-tone bmp must decode");
    assert!((1..=PREVIEW_DESKTOP_MAX_W).contains(&decoded.desktop_w));
    assert!((1..=PREVIEW_DESKTOP_MAX_H).contains(&decoded.desktop_h));
    assert_eq!(
        decoded.desktop_bgra.len(),
        (decoded.desktop_w as usize) * (decoded.desktop_h as usize) * 4
    );
    assert!((1..=PREVIEW_LOCK_MAX_W).contains(&decoded.lock_w));
    assert!((1..=PREVIEW_LOCK_MAX_H).contains(&decoded.lock_h));
    assert_eq!(
        decoded.lock_bgra.len(),
        (decoded.lock_w as usize) * (decoded.lock_h as usize) * 4
    );

    // Two-pass box blur smears the sharp black/white seam into intermediate gray pixels.
    let has_mid_gray = decoded.lock_bgra.as_chunks::<4>().0.iter().any(|px| {
        let argb = u32::from_ne_bytes(*px);
        let r = (argb >> 16) & 0xff;
        r > 20 && r < 235
    });
    assert!(has_mid_gray, "expected frosted lock blur to produce intermediate gray");
}
